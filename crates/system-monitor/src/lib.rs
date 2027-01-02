//! Unified system monitoring service collecting CPU (total, per-core, frequency),
//! memory (via Win32 `MemoryPlatform`), disks, uptime, and bounded history buffers.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use optimizer_common::Result;
use optimizer_core::{
    CoreUsage, CpuCoreEfficiency, DiskInfo, MemoryPlatform, MetricStatus, ProcessInfo,
    SystemHistoryPoint, SystemPlatform, SystemSnapshot, SystemStaticInfo, TopProcessSummary,
};
use parking_lot::Mutex;
use sysinfo::{CpuRefreshKind, Disks, RefreshKind, System};

const MAX_IN_MEMORY_HISTORY: usize = 300;

/// Operational flags embedded into each `SystemSnapshot` for the Dashboard UI.
#[derive(Debug, Clone)]
pub struct MonitorAutomationFlags {
    pub active_performance_mode: String,
    pub rules_auto_apply: bool,
    pub dynamic_scheduler_enabled: bool,
    pub dynamic_scheduler_dry_run: bool,
    pub auto_memory_clean_enabled: bool,
}

impl Default for MonitorAutomationFlags {
    fn default() -> Self {
        Self {
            active_performance_mode: "normal".to_string(),
            rules_auto_apply: true,
            dynamic_scheduler_enabled: false,
            dynamic_scheduler_dry_run: true,
            auto_memory_clean_enabled: false,
        }
    }
}

struct MonitorInner {
    sys: System,
    disks: Disks,
    last_disk_refresh_at: Instant,
    static_info: SystemStaticInfo,
    history: VecDeque<SystemHistoryPoint>,
    last_snapshot: Option<SystemSnapshot>,
    last_collected_at: Option<Instant>,
    last_error: Option<String>,
}

/// Separate lightweight system monitor decoupled from process enumeration (Section 11).
pub struct SystemMonitor<S: SystemPlatform, M: MemoryPlatform> {
    sys_platform: Arc<S>,
    mem_platform: Arc<M>,
    inner: Mutex<MonitorInner>,
}

impl<S: SystemPlatform, M: MemoryPlatform> SystemMonitor<S, M> {
    pub fn new(sys_platform: Arc<S>, mem_platform: Arc<M>) -> Result<Self> {
        let mut sys = System::new_with_specifics(
            RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()),
        )
        .map_err(|e| optimizer_common::OptimizerError::ConfigError(format!("sysinfo init failed: {e}")))?;
        sys.refresh_cpu_all();
        let disks = Disks::new_with_refreshed_list()
            .map_err(|e| optimizer_common::OptimizerError::ConfigError(format!("sysinfo disks init failed: {e}")))?;
        let static_info = sys_platform.query_static_info()?;

        Ok(Self {
            sys_platform,
            mem_platform,
            inner: Mutex::new(MonitorInner {
                sys,
                disks,
                last_disk_refresh_at: Instant::now(),
                static_info,
                history: VecDeque::with_capacity(MAX_IN_MEMORY_HISTORY),
                last_snapshot: None,
                last_collected_at: None,
                last_error: None,
            }),
        })
    }

    /// Returns cached static hardware/OS/CPU-Sets topology.
    pub fn static_info(&self) -> SystemStaticInfo {
        self.inner.lock().static_info.clone()
    }

    /// Refreshes system metrics and builds a unified `SystemSnapshot`.
    pub fn collect_snapshot(
        &self,
        processes: &[ProcessInfo],
        flags: &MonitorAutomationFlags,
    ) -> Result<SystemSnapshot> {
        let memory = match self.mem_platform.query_system_memory() {
            Ok(m) => m,
            Err(err) => {
                self.inner.lock().last_error = Some(err.to_string());
                return Err(err);
            }
        };
        let uptime_secs = self.sys_platform.system_uptime_secs();
        let now_ms = chrono::Utc::now().timestamp_millis();

        let mut guard = self.inner.lock();
        guard.sys.refresh_cpu_all();
        let disk_now = Instant::now();
        let disk_dt_secs = disk_now
            .saturating_duration_since(guard.last_disk_refresh_at)
            .as_secs_f64();
        guard.disks.refresh(true);
        guard.last_disk_refresh_at = disk_now;

        let total_cpu_usage_pct = guard.sys.global_cpu_usage().clamp(0.0, 100.0);
        let cpu_sets = &guard.static_info.cpu_sets;

        let mut freq_sum: u64 = 0;
        let mut per_core_usage = Vec::with_capacity(guard.sys.cpus().len());
        for (idx, cpu) in guard.sys.cpus().iter().enumerate() {
            let freq = cpu.frequency();
            freq_sum = freq_sum.saturating_add(freq);
            let (group, core_type) = cpu_sets
                .get(idx)
                .map(|cs| (cs.group, cs.core_type))
                .unwrap_or((0, CpuCoreEfficiency::Standard));

            per_core_usage.push(CoreUsage {
                logical_index: idx as u32,
                group,
                usage_pct: cpu.usage().clamp(0.0, 100.0),
                frequency_mhz: freq,
                core_type,
            });
        }

        let cpu_frequency_mhz = if !per_core_usage.is_empty() {
            freq_sum / (per_core_usage.len() as u64)
        } else {
            0
        };

        let mut disks = Vec::with_capacity(guard.disks.len());
        let mut total_disk_space: u64 = 0;
        let mut total_disk_used: u64 = 0;

        for d in guard.disks.iter() {
            let total = d.total_space();
            let avail = d.available_space();
            let used = total.saturating_sub(avail);
            total_disk_space = total_disk_space.saturating_add(total);
            total_disk_used = total_disk_used.saturating_add(used);
            let usage_pct = if total > 0 {
                (used as f64 / total as f64 * 100.0) as f32
            } else {
                0.0
            };
            let io = d.usage();
            let read_bps = compute_bytes_per_sec(io.read_bytes, disk_dt_secs);
            let write_bps = compute_bytes_per_sec(io.written_bytes, disk_dt_secs);

            disks.push(DiskInfo {
                name: d.name().to_string_lossy().into_owned(),
                mount_point: d.mount_point().to_string_lossy().into_owned(),
                file_system: d.file_system().to_string_lossy().into_owned(),
                total_bytes: total,
                used_bytes: used,
                available_bytes: avail,
                usage_pct,
                read_bytes_per_sec: read_bps,
                written_bytes_per_sec: write_bps,
            });
        }

        let total_disk_usage_pct = if total_disk_space > 0 {
            (total_disk_used as f64 / total_disk_space as f64 * 100.0) as f32
        } else {
            0.0
        };

        // Top 5 CPU & Memory consumers
        let mut by_cpu: Vec<&ProcessInfo> = processes.iter().collect();
        by_cpu.sort_by(|a, b| {
            b.cpu_usage_normalized_pct
                .total_cmp(&a.cpu_usage_normalized_pct)
        });
        let top_cpu_processes = by_cpu
            .into_iter()
            .take(5)
            .map(|p| TopProcessSummary {
                pid: p.pid,
                name: p.name.clone(),
                cpu_usage_pct: p.cpu_usage_normalized_pct,
                working_set_bytes: p.working_set_bytes,
                private_bytes: p.private_bytes,
            })
            .collect();

        let mut by_mem: Vec<&ProcessInfo> = processes.iter().collect();
        by_mem.sort_by_key(|p| std::cmp::Reverse(p.working_set_bytes));
        let top_memory_processes = by_mem
            .into_iter()
            .take(5)
            .map(|p| TopProcessSummary {
                pid: p.pid,
                name: p.name.clone(),
                cpu_usage_pct: p.cpu_usage_normalized_pct,
                working_set_bytes: p.working_set_bytes,
                private_bytes: p.private_bytes,
            })
            .collect();

        let snapshot = SystemSnapshot {
            timestamp_ms: now_ms,
            total_cpu_usage_pct,
            cpu_metric_healthy: true,
            cpu_metric_status: Some(MetricStatus::Valid(total_cpu_usage_pct)),
            cpu_frequency_mhz,
            per_core_usage,
            memory: memory.clone(),
            disks,
            total_disk_usage_pct,
            process_count: processes.len(),
            uptime_secs,
            active_performance_mode: flags.active_performance_mode.clone(),
            rules_auto_apply: flags.rules_auto_apply,
            dynamic_scheduler_enabled: flags.dynamic_scheduler_enabled,
            dynamic_scheduler_dry_run: flags.dynamic_scheduler_dry_run,
            auto_memory_clean_enabled: flags.auto_memory_clean_enabled,
            top_cpu_processes,
            top_memory_processes,
        };

        if guard.history.len() >= MAX_IN_MEMORY_HISTORY {
            guard.history.pop_front();
        }
        guard.history.push_back(SystemHistoryPoint {
            timestamp_ms: now_ms,
            cpu_usage_pct: total_cpu_usage_pct,
            memory_usage_pct: memory.memory_load_pct,
            disk_usage_pct: total_disk_usage_pct,
            process_count: processes.len() as u32,
        });
        guard.last_snapshot = Some(snapshot.clone());
        guard.last_collected_at = Some(Instant::now());
        guard.last_error = None;

        Ok(snapshot)
    }

    /// Returns explicit health status of the most recent system CPU reading using a monotonic
    /// staleness check so missing or stale samples never masquerade as `0.0%` CPU idle.
    pub fn cpu_metric_status(&self, max_stale: Duration) -> MetricStatus<f32> {
        let guard = self.inner.lock();
        if let Some(ref err) = guard.last_error {
            return MetricStatus::Error(err.clone());
        }
        let (Some(snap), Some(collected_at)) = (&guard.last_snapshot, guard.last_collected_at)
        else {
            return MetricStatus::Unavailable;
        };
        if collected_at.elapsed() > max_stale {
            return MetricStatus::Stale;
        }
        if !snap.total_cpu_usage_pct.is_finite() {
            return MetricStatus::Error("Non-finite CPU percentage".to_string());
        }
        MetricStatus::Valid(snap.total_cpu_usage_pct)
    }

    /// Records an external monitoring collection error so consumers immediately see `MetricStatus::Error`.
    pub fn record_collection_error(&self, err: impl Into<String>) {
        self.inner.lock().last_error = Some(err.into());
    }

    /// Returns the most recent collected `SystemSnapshot`.
    pub fn last_snapshot(&self) -> Option<SystemSnapshot> {
        self.inner.lock().last_snapshot.clone()
    }

    /// Returns in-memory rolling history points for Dashboard charts.
    pub fn recent_history(&self) -> Vec<SystemHistoryPoint> {
        self.inner.lock().history.iter().cloned().collect()
    }
}

/// Converts cumulative bytes read/written since the previous disk refresh into bytes/sec
/// using the actual monotonic elapsed interval `dt_secs`.
pub fn compute_bytes_per_sec(delta_bytes: u64, dt_secs: f64) -> Option<u64> {
    if !dt_secs.is_finite() || dt_secs < 0.05 {
        return Some(0);
    }
    let bps = (delta_bytes as f64) / dt_secs;
    if !bps.is_finite() || bps < 0.0 {
        return Some(0);
    }
    Some(bps.round().min(u64::MAX as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{
        CpuSetInfo, ProcessIdentity, ProcessMemorySnapshot, SystemMemoryInfo,
    };

    struct MockSys;
    impl SystemPlatform for MockSys {
        fn query_static_info(&self) -> Result<SystemStaticInfo> {
            Ok(SystemStaticInfo {
                os_name: "Windows".into(),
                os_version: "11".into(),
                os_build: "22631".into(),
                architecture: "x86_64".into(),
                hostname: "test-host".into(),
                cpu_brand: "Test CPU".into(),
                physical_core_count: 4,
                logical_processor_count: 8,
                processor_group_count: 1,
                has_hybrid_cores: false,
                cpu_sets_supported: true,
                cpu_sets: Vec::new(),
            })
        }
        fn query_cpu_sets(&self) -> Result<Vec<CpuSetInfo>> {
            Ok(Vec::new())
        }
        fn system_uptime_secs(&self) -> u64 {
            3600
        }
        fn query_disks(&self) -> Result<Vec<DiskInfo>> {
            Ok(Vec::new())
        }
    }

    struct MockMem;
    impl MemoryPlatform for MockMem {
        fn query_system_memory(&self) -> Result<SystemMemoryInfo> {
            Ok(SystemMemoryInfo {
                total_physical_bytes: 16 * 1024 * 1024 * 1024,
                used_physical_bytes: 8 * 1024 * 1024 * 1024,
                available_physical_bytes: 8 * 1024 * 1024 * 1024,
                memory_load_pct: 50.0,
                commit_total_bytes: 10 * 1024 * 1024 * 1024,
                commit_limit_bytes: 20 * 1024 * 1024 * 1024,
                commit_peak_bytes: 11 * 1024 * 1024 * 1024,
                pagefile_total_bytes: 20 * 1024 * 1024 * 1024,
                pagefile_available_bytes: 10 * 1024 * 1024 * 1024,
                pagefile_used_bytes: 10 * 1024 * 1024 * 1024,
                system_cache_bytes: 2 * 1024 * 1024 * 1024,
                kernel_total_bytes: 512 * 1024 * 1024,
                kernel_paged_bytes: 384 * 1024 * 1024,
                kernel_nonpaged_bytes: 128 * 1024 * 1024,
                page_size_bytes: 4096,
                standby_bytes: None,
                standby_core_bytes: None,
                standby_normal_bytes: None,
                standby_reserve_bytes: None,
                modified_page_list_bytes: None,
                free_and_zero_bytes: None,
                timestamp_ms: 1_700_000_000_000,
            })
        }
        fn query_process_memory(&self, _id: ProcessIdentity) -> Result<ProcessMemorySnapshot> {
            unreachable!()
        }
        fn empty_working_set(&self, _id: ProcessIdentity) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn collects_unified_snapshot_and_history() {
        let monitor = SystemMonitor::new(Arc::new(MockSys), Arc::new(MockMem)).expect("init");
        // Before first collection, status must be Unavailable (never 0% Valid!)
        assert_eq!(
            monitor.cpu_metric_status(Duration::from_secs(5)),
            MetricStatus::Unavailable
        );

        let snap = monitor
            .collect_snapshot(&[], &MonitorAutomationFlags::default())
            .expect("collect");
        assert_eq!(snap.uptime_secs, 3600);
        assert!((snap.memory.memory_load_pct - 50.0).abs() < 0.01);
        assert!(snap.cpu_metric_healthy);
        assert_eq!(monitor.recent_history().len(), 1);
        assert!(monitor.cpu_metric_status(Duration::from_secs(5)).is_valid());

        // Zero max_stale triggers Stale detection cleanly after a brief tick
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            monitor.cpu_metric_status(Duration::from_millis(1)),
            MetricStatus::Stale
        );

        // Explicit error state surfaces as Error instead of 0%
        monitor.record_collection_error("WMI/PDH unavailable");
        assert!(matches!(
            monitor.cpu_metric_status(Duration::from_secs(5)),
            MetricStatus::Error(_)
        ));
    }

    #[test]
    fn disk_io_rate_scales_by_actual_monotonic_interval() {
        // 1 MiB over 250ms => 4 MiB/s
        assert_eq!(compute_bytes_per_sec(1_000_000, 0.25), Some(4_000_000));
        // 5 MiB over 5s => 1 MiB/s
        assert_eq!(compute_bytes_per_sec(5_000_000, 5.0), Some(1_000_000));
        // Degenerate near-zero dt does not divide by zero or overflow
        assert_eq!(compute_bytes_per_sec(1_000_000, 0.0), Some(0));
        assert_eq!(compute_bytes_per_sec(1_000_000, 0.01), Some(0));
    }
}
