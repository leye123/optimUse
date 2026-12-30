//! Controlled live A/B comparison benchmark communicating directly with the running
//! `RustSystemOptimizerService` over its secured Named Pipe (`\\.\pipe\RustSystemOptimizer_v1`).
//!
//! Usage:
//!   cargo run --release -p optimizer-service --example ab_benchmark
//!
//! Helper child modes spawned internally by the benchmark:
//!   ab_benchmark --cpu-hog <threads>
//!   ab_benchmark --mem-holder <mib>

use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use optimizer_common::AppConfig;
use optimizer_core::{
    DynamicSchedulerSnapshot, OperationLogEntry, ProcessDetail, ServiceStatusInfo,
    SystemMemoryInfo, SystemSnapshot, WorkingSetCleanResult,
};
use optimizer_ipc::{IpcClient, IpcCommand, DEFAULT_PIPE_NAME};
use serde_json::{json, Value};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(mode) = args.first().map(String::as_str) {
        match mode {
            "--cpu-hog" => {
                let threads: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(12);
                run_cpu_hog(threads);
                return Ok(());
            }
            "--mem-holder" => {
                let mib: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(256);
                run_mem_holder(mib);
                return Ok(());
            }
            _ => {}
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_ab_benchmark())
}

/// Child mode: saturates CPU across `threads` busy-spinning threads until terminated.
fn run_cpu_hog(threads: usize) {
    let mut handles = Vec::with_capacity(threads);
    for t in 0..threads {
        handles.push(std::thread::spawn(move || {
            let mut acc: u64 = (t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1);
            loop {
                for _ in 0..100_000 {
                    acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    std::hint::black_box(acc);
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
}

/// Child mode: allocates and dirties `mib` MiB of private memory, then stays idle so
/// Windows & `EmptyWorkingSet` can trim its resident working set safely.
fn run_mem_holder(mib: usize) {
    let total_bytes = mib * 1024 * 1024;
    let mut buf = vec![0u8; total_bytes];
    // Touch every 4 KiB page so all pages become resident in Working Set.
    let mut i = 0;
    while i < buf.len() {
        buf[i] = ((i / 4096) & 0xFF) as u8;
        i += 4096;
    }
    std::hint::black_box(&buf);
    println!("MEM_HOLDER_READY pid={} mib={}", std::process::id(), mib);
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

struct ChildGuard(Option<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Debug, Clone)]
struct LatencyStats {
    samples: usize,
    compute_avg_ms: f64,
    compute_p95_ms: f64,
    compute_max_ms: f64,
    jitter_avg_ms: f64,
    jitter_max_ms: f64,
}

/// Runs a fixed CPU work unit + 20ms sleep scheduling jitter probe for `duration` seconds
/// on the benchmark (foreground-protected) process.
fn measure_foreground_responsiveness(duration: Duration) -> LatencyStats {
    let start = Instant::now();
    let mut compute_ms_list = Vec::new();
    let mut jitter_ms_list = Vec::new();

    while start.elapsed() < duration {
        // 1. Measure wakeup scheduling jitter over a 20ms sleep.
        let t_sleep = Instant::now();
        std::thread::sleep(Duration::from_millis(20));
        let slept_ms = t_sleep.elapsed().as_secs_f64() * 1000.0;
        jitter_ms_list.push((slept_ms - 20.0).max(0.0));

        // 2. Measure fixed foreground compute latency (~10-15ms unloaded).
        let t_work = Instant::now();
        let mut x: u64 = 0x1234_5678_9ABC_DEF0;
        for _ in 0..8_000_000u64 {
            x = x.wrapping_mul(2862933555777941757).wrapping_add(3037000493);
        }
        std::hint::black_box(x);
        compute_ms_list.push(t_work.elapsed().as_secs_f64() * 1000.0);
    }

    compute_ms_list.sort_by(|a, b| a.total_cmp(b));
    jitter_ms_list.sort_by(|a, b| a.total_cmp(b));

    let n = compute_ms_list.len().max(1);
    let compute_avg = compute_ms_list.iter().sum::<f64>() / n as f64;
    let p95_idx = ((n as f64 * 0.95) as usize).min(n - 1);
    let compute_p95 = compute_ms_list.get(p95_idx).copied().unwrap_or(0.0);
    let compute_max = compute_ms_list.last().copied().unwrap_or(0.0);

    let nj = jitter_ms_list.len().max(1);
    let jitter_avg = jitter_ms_list.iter().sum::<f64>() / nj as f64;
    let jitter_max = jitter_ms_list.last().copied().unwrap_or(0.0);

    LatencyStats {
        samples: compute_ms_list.len(),
        compute_avg_ms: compute_avg,
        compute_p95_ms: compute_p95,
        compute_max_ms: compute_max,
        jitter_avg_ms: jitter_avg,
        jitter_max_ms: jitter_max,
    }
}

async fn run_ab_benchmark() -> anyhow::Result<()> {
    let client = Arc::new(IpcClient::new(DEFAULT_PIPE_NAME, Duration::from_secs(5)));

    let status: ServiceStatusInfo = serde_json::from_value(
        client
            .send_command(IpcCommand::GetServiceStatus, Value::Null)
            .await?,
    )?;
    let initial_cfg: AppConfig = serde_json::from_value(
        client
            .send_command(IpcCommand::GetAppConfig, Value::Null)
            .await?,
    )?;
    let initial_snap: SystemSnapshot = serde_json::from_value(
        client
            .send_command(IpcCommand::GetSystemSnapshot, Value::Null)
            .await?,
    )?;

    println!("=== LIVE SERVICE CONNECTION ===");
    println!(
        "mode={} elevated={} service_running={} uptime={}s",
        status.mode, status.is_elevated, status.service_running, status.uptime_secs
    );
    println!(
        "Initial config: rules_auto_apply={} dyn_sched(enabled={}, dry_run={}) auto_mem(enabled={}, allowed={:?})",
        initial_cfg.rules_auto_apply,
        initial_cfg.dynamic_scheduler.enabled,
        initial_cfg.dynamic_scheduler.dry_run,
        initial_cfg.auto_memory_clean.enabled,
        initial_cfg.auto_memory_clean.allowed_processes
    );
    println!(
        "Initial host snapshot: CPU={:.1}% RAM={:.1}% ({:.1}/{:.1} MiB, avail={:.1} MiB) procs={}",
        initial_snap.total_cpu_usage_pct,
        initial_snap.memory.memory_load_pct,
        initial_snap.memory.used_physical_bytes as f64 / 1048576.0,
        initial_snap.memory.total_physical_bytes as f64 / 1048576.0,
        initial_snap.memory.available_physical_bytes as f64 / 1048576.0,
        initial_snap.process_count
    );

    let exe = std::env::current_exe()?;
    let my_pid = std::process::id();

    // Keep reporting our benchmark process as the active foreground window to Session 0 service.
    let stop_fg = Arc::new(AtomicBool::new(false));
    let fg_client = Arc::clone(&client);
    let fg_flag = Arc::clone(&stop_fg);
    let fg_task = tokio::spawn(async move {
        while !fg_flag.load(Ordering::Relaxed) {
            let _ = fg_client
                .send_command(IpcCommand::ReportForegroundPid, json!({ "pid": my_pid }))
                .await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });

    // =========================================================================
    // EXPERIMENT A: DYNAMIC CPU SCHEDULER (ProBalance-inspired) BEFORE vs AFTER
    // =========================================================================
    println!("\n=== EXPERIMENT A: DYNAMIC CPU SCHEDULER (BEFORE vs AFTER) ===");

    // Baseline unloaded foreground measurement
    let unloaded = tokio::task::spawn_blocking(|| {
        measure_foreground_responsiveness(Duration::from_secs(3))
    })
    .await?;
    println!(
        "[A0 Unloaded Baseline] compute_avg={:.2}ms p95={:.2}ms max={:.2}ms | sleep_jitter_avg={:.2}ms max={:.2}ms (n={})",
        unloaded.compute_avg_ms,
        unloaded.compute_p95_ms,
        unloaded.compute_max_ms,
        unloaded.jitter_avg_ms,
        unloaded.jitter_max_ms,
        unloaded.samples
    );

    // Disable dynamic scheduler first
    let mut cfg_a_off = initial_cfg.clone();
    cfg_a_off.dynamic_scheduler.enabled = false;
    cfg_a_off.auto_memory_clean.enabled = false;
    client
        .send_command(IpcCommand::UpdateAppConfig, serde_json::to_value(&cfg_a_off)?)
        .await?;

    // Spawn 12-thread CPU hog child process
    let logical_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let hog_child = Command::new(&exe)
        .args(["--cpu-hog", &logical_cpus.to_string()])
        .spawn()?;
    let hog_pid = hog_child.id();
    let mut hog_guard = ChildGuard(Some(hog_child));
    println!("Spawned background CPU hog pid={} threads={}", hog_pid, logical_cpus);

    // Wait 3s for CPU hog to reach steady saturation
    tokio::time::sleep(Duration::from_secs(3)).await;

    let snap_a_before: SystemSnapshot = serde_json::from_value(
        client
            .send_command(IpcCommand::GetSystemSnapshot, Value::Null)
            .await?,
    )?;
    let hog_detail_before: ProcessDetail = serde_json::from_value(
        client
            .send_command(IpcCommand::GetProcessDetail, json!({ "pid": hog_pid }))
            .await?,
    )?;

    let before_cpu_stats = tokio::task::spawn_blocking(|| {
        measure_foreground_responsiveness(Duration::from_secs(8))
    })
    .await?;

    println!(
        "[A1 Scheduler OFF] sys_cpu={:.1}% hog_cpu={:.1}% hog_priority={:?} | fg_compute_avg={:.2}ms p95={:.2}ms max={:.2}ms | fg_jitter_avg={:.2}ms max={:.2}ms (n={})",
        snap_a_before.total_cpu_usage_pct,
        hog_detail_before.info.cpu_usage_normalized_pct,
        hog_detail_before.info.priority,
        before_cpu_stats.compute_avg_ms,
        before_cpu_stats.compute_p95_ms,
        before_cpu_stats.compute_max_ms,
        before_cpu_stats.jitter_avg_ms,
        before_cpu_stats.jitter_max_ms,
        before_cpu_stats.samples
    );

    // Now ENABLE dynamic scheduler (dry_run = false) with 2s/3s benchmark trigger durations
    let mut cfg_a_on = cfg_a_off.clone();
    cfg_a_on.dynamic_scheduler.enabled = true;
    cfg_a_on.dynamic_scheduler.dry_run = false;
    cfg_a_on.dynamic_scheduler.system_cpu_high_pct = 80.0;
    cfg_a_on.dynamic_scheduler.system_high_duration_secs = 2;
    cfg_a_on.dynamic_scheduler.process_cpu_high_pct = 20.0;
    cfg_a_on.dynamic_scheduler.process_high_duration_secs = 3;
    cfg_a_on.dynamic_scheduler.system_cpu_restore_pct = 65.0;
    cfg_a_on.dynamic_scheduler.restore_duration_secs = 3;
    cfg_a_on.dynamic_scheduler.cooldown_secs = 10;
    cfg_a_on.dynamic_scheduler.protect_foreground = true;
    client
        .send_command(IpcCommand::UpdateAppConfig, serde_json::to_value(&cfg_a_on)?)
        .await?;

    // Poll until live service throttles the hog process (up to 15s)
    let mut throttled_in_secs = None;
    let t_wait = Instant::now();
    while t_wait.elapsed() < Duration::from_secs(15) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sched_snap: DynamicSchedulerSnapshot = serde_json::from_value(
            client
                .send_command(IpcCommand::GetSchedulerSnapshot, Value::Null)
                .await?,
        )?;
        if sched_snap.throttled_pids.contains(&hog_pid) {
            throttled_in_secs = Some(t_wait.elapsed().as_secs_f64());
            break;
        }
    }

    let hog_detail_after: ProcessDetail = serde_json::from_value(
        client
            .send_command(IpcCommand::GetProcessDetail, json!({ "pid": hog_pid }))
            .await?,
    )?;
    let snap_a_after: SystemSnapshot = serde_json::from_value(
        client
            .send_command(IpcCommand::GetSystemSnapshot, Value::Null)
            .await?,
    )?;

    let after_cpu_stats = tokio::task::spawn_blocking(|| {
        measure_foreground_responsiveness(Duration::from_secs(8))
    })
    .await?;

    println!(
        "[A2 Scheduler ON]  triggered_after={:?}s sys_cpu={:.1}% hog_cpu={:.1}% hog_priority={:?} (orig={:?}) | fg_compute_avg={:.2}ms p95={:.2}ms max={:.2}ms | fg_jitter_avg={:.2}ms max={:.2}ms (n={})",
        throttled_in_secs.map(|s| format!("{s:.1}")),
        snap_a_after.total_cpu_usage_pct,
        hog_detail_after.info.cpu_usage_normalized_pct,
        hog_detail_after.info.priority,
        hog_detail_after.original_priority,
        after_cpu_stats.compute_avg_ms,
        after_cpu_stats.compute_p95_ms,
        after_cpu_stats.compute_max_ms,
        after_cpu_stats.jitter_avg_ms,
        after_cpu_stats.jitter_max_ms,
        after_cpu_stats.samples
    );

    // Stop CPU hog cleanly
    if let Some(mut c) = hog_guard.0.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    tokio::time::sleep(Duration::from_secs(2)).await;

    // =========================================================================
    // EXPERIMENT B: AUTO MEMORY CLEANING BEFORE vs AFTER
    // =========================================================================
    println!("\n=== EXPERIMENT B: AUTO MEMORY CLEANING (BEFORE vs AFTER) ===");

    let mem_child = Command::new(&exe)
        .args(["--mem-holder", "256"])
        .spawn()?;
    let mem_pid = mem_child.id();
    let mut mem_guard = ChildGuard(Some(mem_child));
    println!("Spawned idle 256 MiB memory holder pid={}", mem_pid);

    // Wait 3s for allocation to complete and service to refresh process metrics
    tokio::time::sleep(Duration::from_secs(3)).await;

    let mem_before_sys: SystemMemoryInfo = serde_json::from_value(
        client
            .send_command(IpcCommand::GetMemoryInfo, Value::Null)
            .await?,
    )?;
    let mem_before_proc: ProcessDetail = serde_json::from_value(
        client
            .send_command(IpcCommand::GetProcessDetail, json!({ "pid": mem_pid }))
            .await?,
    )?;
    println!(
        "[B1 Auto-Clean OFF] holder_ws={:.1} MiB holder_private={:.1} MiB | sys_ram={:.1}% (used={:.1} MiB, avail={:.1} MiB)",
        mem_before_proc.info.working_set_bytes as f64 / 1048576.0,
        mem_before_proc.info.private_bytes as f64 / 1048576.0,
        mem_before_sys.memory_load_pct,
        mem_before_sys.used_physical_bytes as f64 / 1048576.0,
        mem_before_sys.available_physical_bytes as f64 / 1048576.0
    );

    // Enable auto_memory_clean targeting our controlled 256 MiB holder + real everyday user apps
    // (chrome.exe, msedge.exe, Code.exe, Weixin.exe) so one single real automatic cycle measures
    // both controlled isolated trimming and real-world host impact.
    let mut cfg_b_on = cfg_a_on.clone();
    cfg_b_on.auto_memory_clean.enabled = true;
    cfg_b_on.auto_memory_clean.memory_threshold_pct =
        (mem_before_sys.memory_load_pct - 5.0).clamp(50.0, 85.0);
    cfg_b_on.auto_memory_clean.hysteresis_pct = 5.0;
    cfg_b_on.auto_memory_clean.duration_secs = 5;
    cfg_b_on.auto_memory_clean.interval_secs = 300;
    cfg_b_on.auto_memory_clean.cooldown_secs = 120;
    cfg_b_on.auto_memory_clean.allowed_processes = vec![
        "ab_benchmark.exe".to_string(),
        "chrome.exe".to_string(),
        "msedge.exe".to_string(),
        "Code.exe".to_string(),
        "Weixin.exe".to_string(),
    ];
    client
        .send_command(IpcCommand::UpdateAppConfig, serde_json::to_value(&cfg_b_on)?)
        .await?;

    // Wait up to 14s for automatic clean history to record mem_pid
    let mut auto_clean_rec: Option<WorkingSetCleanResult> = None;
    let mut all_auto_recs: Vec<WorkingSetCleanResult> = Vec::new();
    let t_mem_wait = Instant::now();
    let b_start_ms = chrono::Utc::now().timestamp_millis() - 1000;
    while t_mem_wait.elapsed() < Duration::from_secs(14) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let hist: Vec<WorkingSetCleanResult> = serde_json::from_value(
            client
                .send_command(IpcCommand::GetMemoryCleanHistory, Value::Null)
                .await?,
        )?;
        let recent_auto: Vec<WorkingSetCleanResult> = hist
            .into_iter()
            .filter(|r| r.automatic && r.timestamp_ms >= b_start_ms)
            .collect();
        if let Some(found) = recent_auto.iter().find(|r| r.pid == mem_pid) {
            auto_clean_rec = Some(found.clone());
            all_auto_recs = recent_auto;
            break;
        }
    }

    let mem_after_sys: SystemMemoryInfo = serde_json::from_value(
        client
            .send_command(IpcCommand::GetMemoryInfo, Value::Null)
            .await?,
    )?;
    let mem_after_proc: ProcessDetail = serde_json::from_value(
        client
            .send_command(IpcCommand::GetProcessDetail, json!({ "pid": mem_pid }))
            .await?,
    )?;
    println!(
        "[B2 Auto-Clean ON]  holder_ws={:.1} MiB holder_private={:.1} MiB | sys_ram={:.1}% (used={:.1} MiB, avail={:.1} MiB)",
        mem_after_proc.info.working_set_bytes as f64 / 1048576.0,
        mem_after_proc.info.private_bytes as f64 / 1048576.0,
        mem_after_sys.memory_load_pct,
        mem_after_sys.used_physical_bytes as f64 / 1048576.0,
        mem_after_sys.available_physical_bytes as f64 / 1048576.0
    );
    if let Some(rec) = &auto_clean_rec {
        println!(
            "  Controlled 256 MiB holder record: success={} before_ws={:.1} MiB after_ws={:.1} MiB trimmed={:.1} MiB",
            rec.success,
            rec.before_working_set_bytes as f64 / 1048576.0,
            rec.after_working_set_bytes as f64 / 1048576.0,
            rec.reclaimed_working_set_bytes as f64 / 1048576.0
        );
    } else {
        println!("  WARNING: Auto-clean record for holder pid not observed within timeout.");
    }

    let real_app_recs: Vec<&WorkingSetCleanResult> = all_auto_recs
        .iter()
        .filter(|r| r.process_name != "ab_benchmark.exe")
        .collect();
    let total_real_trimmed: i64 = real_app_recs
        .iter()
        .filter(|r| r.success)
        .map(|r| r.reclaimed_working_set_bytes)
        .sum();
    let total_all_trimmed: i64 = all_auto_recs
        .iter()
        .filter(|r| r.success)
        .map(|r| r.reclaimed_working_set_bytes)
        .sum();
    println!(
        "  Cycle total: {} succeeded / {} attempted | all_ws_trimmed={:.1} MiB | real_user_apps_trimmed={:.1} MiB ({} procs)",
        all_auto_recs.iter().filter(|r| r.success).count(),
        all_auto_recs.len(),
        total_all_trimmed as f64 / 1048576.0,
        total_real_trimmed as f64 / 1048576.0,
        real_app_recs.iter().filter(|r| r.success).count()
    );
    let mut top_real = real_app_recs.clone();
    top_real.sort_by(|a, b| b.reclaimed_working_set_bytes.cmp(&a.reclaimed_working_set_bytes));
    for item in top_real.iter().take(10) {
        println!(
            "    - {} (PID {}): {:.1} MiB -> {:.1} MiB (trimmed {:.1} MiB, ok={})",
            item.process_name,
            item.pid,
            item.before_working_set_bytes as f64 / 1048576.0,
            item.after_working_set_bytes as f64 / 1048576.0,
            item.reclaimed_working_set_bytes as f64 / 1048576.0,
            item.success
        );
    }

    // Terminate memory holder cleanly
    if let Some(mut c) = mem_guard.0.take() {
        let _ = c.kill();
        let _ = c.wait();
    }

    // =========================================================================
    // FINAL: PERSIST SAFE PRODUCTION CONFIG (BOTH AUTO FEATURES ENABLED)
    // =========================================================================
    println!("\n=== FINAL: PERSISTING PRODUCTION CONFIG (BOTH AUTO FEATURES ENABLED) ===");
    let mut prod_cfg = initial_cfg.clone();
    prod_cfg.rules_auto_apply = true;
    prod_cfg.dynamic_scheduler.enabled = true;
    prod_cfg.dynamic_scheduler.dry_run = false;
    prod_cfg.dynamic_scheduler.system_cpu_high_pct = 85.0;
    prod_cfg.dynamic_scheduler.system_high_duration_secs = 5;
    prod_cfg.dynamic_scheduler.process_cpu_high_pct = 20.0;
    prod_cfg.dynamic_scheduler.process_high_duration_secs = 10;
    prod_cfg.dynamic_scheduler.system_cpu_restore_pct = 65.0;
    prod_cfg.dynamic_scheduler.restore_duration_secs = 10;
    prod_cfg.dynamic_scheduler.cooldown_secs = 30;
    prod_cfg.dynamic_scheduler.protect_foreground = true;

    prod_cfg.auto_memory_clean.enabled = true;
    prod_cfg.auto_memory_clean.memory_threshold_pct = 85.0;
    prod_cfg.auto_memory_clean.hysteresis_pct = 5.0;
    prod_cfg.auto_memory_clean.duration_secs = 15;
    prod_cfg.auto_memory_clean.interval_secs = 300;
    prod_cfg.auto_memory_clean.min_available_mb = 1024;
    prod_cfg.auto_memory_clean.cooldown_secs = 120;
    prod_cfg.auto_memory_clean.allowed_processes = vec![
        "chrome.exe".to_string(),
        "msedge.exe".to_string(),
        "Code.exe".to_string(),
        "Weixin.exe".to_string(),
    ];

    let saved_cfg: AppConfig = serde_json::from_value(
        client
            .send_command(IpcCommand::UpdateAppConfig, serde_json::to_value(&prod_cfg)?)
            .await?,
    )?;
    println!(
        "Live service config confirmed: rules_auto_apply={} dyn_sched(enabled={}, dry_run={}) auto_mem(enabled={}, threshold={}%, allowed={:?})",
        saved_cfg.rules_auto_apply,
        saved_cfg.dynamic_scheduler.enabled,
        saved_cfg.dynamic_scheduler.dry_run,
        saved_cfg.auto_memory_clean.enabled,
        saved_cfg.auto_memory_clean.memory_threshold_pct,
        saved_cfg.auto_memory_clean.allowed_processes
    );

    let recent_logs: Vec<OperationLogEntry> = serde_json::from_value(
        client
            .send_command(
                IpcCommand::GetOperationLogs,
                json!({ "category": "scheduler,memory", "limit": 20 }),
            )
            .await?,
    )?;

    println!("\n=== RECENT SERVICE AUDIT LOGS (scheduler & memory) ===");
    for l in recent_logs.iter().take(12) {
        println!(
            "  [{}] {} | target={:?}({:?}) | before={:?} | after={:?} | ok={} dry_run={}",
            l.category,
            l.action,
            l.target_process,
            l.target_pid,
            l.before_value,
            l.after_value,
            l.success,
            l.dry_run
        );
    }

    stop_fg.store(true, Ordering::Relaxed);
    let _ = fg_task.await;
    Ok(())
}
