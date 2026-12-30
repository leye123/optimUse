//! Headless background service runtime hosting:
//! - Periodic ProcessMonitor + RuleEngine + DynamicCpuScheduler + PerformanceModeController
//! - Separate periodic SystemMonitor + AutoMemoryCleaner
//! - Batched SQLite telemetry/log writer + retention pruner
//! - Secured Windows Named Pipe IPC server (`IpcHandler`)

use std::sync::Arc;
use std::time::{Duration, Instant};

use optimizer_common::{AppConfig, AppPaths, OptimizerError, Result};
use optimizer_core::{
    rules::validate_rule, validate_watchdog_rule, OperationLogEntry, PerformanceProfile,
    PowerPlatform, PriorityClass, ProcessPlatform, ProcessRule, ServiceStatusInfo,
    SystemHistoryPoint, SystemPlatform, WatchdogRule,
};
use optimizer_ipc::{
    ClientIdentity, IpcCommand, IpcHandler, IpcRequest, IpcResponse, IpcServer, DEFAULT_PIPE_NAME,
};
use optimizer_memory::MemoryManager;
use optimizer_monitor::{MonitorAutomationFlags, SystemMonitor};
use optimizer_process::ProcessManager;
use optimizer_rules::{PerformanceModeController, RuleEngine, WatchdogExecutor};
use optimizer_storage::{HistoryBatchBuffer, ProcessHistoryRow, StorageRepository};
use optimizer_windows::WindowsPlatform;
use parking_lot::RwLock;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;

/// Core headless engine shared between background monitoring loops and IPC handlers.
pub struct ServiceRuntime {
    paths: AppPaths,
    pipe_name: String,
    started_at: Instant,
    platform: Arc<WindowsPlatform>,
    process_mgr: Arc<ProcessManager<WindowsPlatform>>,
    memory_mgr: Arc<MemoryManager<WindowsPlatform>>,
    system_monitor: Arc<SystemMonitor<WindowsPlatform, WindowsPlatform>>,
    rule_engine: Arc<RuleEngine>,
    watchdog: Arc<WatchdogExecutor>,
    mode_controller: Arc<PerformanceModeController>,
    storage: Arc<StorageRepository>,
    batch_buffer: Arc<HistoryBatchBuffer>,
    config: RwLock<AppConfig>,
    /// Interactive session foreground PID reported by the GUI tray/client for Session 0 protection.
    reported_foreground: RwLock<Option<(u32, i64)>>,
}

impl ServiceRuntime {
    /// Initializes storage, config, platform telemetry, rules, saved rollback states, and profiles.
    pub fn initialize(paths: AppPaths, pipe_name: Option<String>) -> Result<Arc<Self>> {
        paths.ensure_dirs()?;

        let storage = Arc::new(StorageRepository::open(&paths.database_file)?);

        // Load config from SQLite or JSON file (preferring JSON if newer/present, syncing both).
        let mut config = match storage.load_app_config()? {
            Some(c) => c,
            None => AppConfig::load_from_file(&paths.config_file)?,
        };
        config.normalize();
        let _ = storage.save_app_config(&config);
        let _ = config.save_to_file(&paths.config_file);

        let platform = Arc::new(WindowsPlatform::new());
        let static_info = platform.query_static_info()?;
        let process_mgr = Arc::new(ProcessManager::new(
            Arc::clone(&platform),
            static_info.logical_processor_count,
        ));
        let memory_mgr = Arc::new(MemoryManager::new(Arc::clone(&platform)));
        let system_monitor = Arc::new(SystemMonitor::new(
            Arc::clone(&platform),
            Arc::clone(&platform),
        )?);

        let saved_states = storage.load_saved_process_states()?;
        process_mgr.load_saved_states(saved_states);

        let rule_engine = Arc::new(RuleEngine::new());
        let rules = storage.list_rules()?;
        let _ = rule_engine.sync_rules(rules, &platform, &process_mgr);

        let watchdog = Arc::new(WatchdogExecutor::new());
        watchdog.set_rules(storage.list_watchdog_rules()?);

        let profiles = storage.list_performance_profiles()?;
        let mode_controller = Arc::new(PerformanceModeController::new(
            profiles,
            config.active_performance_mode.clone(),
        ));

        // Initial warm-up refresh so first GUI query immediately has live data.
        let _ = process_mgr.refresh();
        let procs = process_mgr.list_processes();
        let flags = MonitorAutomationFlags {
            active_performance_mode: mode_controller.active_mode_id(),
            rules_auto_apply: config.rules_auto_apply,
            dynamic_scheduler_enabled: config.dynamic_scheduler.enabled,
            dynamic_scheduler_dry_run: config.dynamic_scheduler.dry_run,
            auto_memory_clean_enabled: config.auto_memory_clean.enabled,
        };
        let _ = system_monitor.collect_snapshot(&procs, &flags);

        let runtime = Arc::new(Self {
            paths,
            pipe_name: pipe_name.unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string()),
            started_at: Instant::now(),
            platform,
            process_mgr,
            memory_mgr,
            system_monitor,
            rule_engine,
            watchdog,
            mode_controller,
            storage,
            batch_buffer: Arc::new(HistoryBatchBuffer::new(30)),
            config: RwLock::new(config),
            reported_foreground: RwLock::new(None),
        });

        let mut startup_log = OperationLogEntry::new("service", "service_started", "service");
        startup_log.after_value = Some(format!(
            "elevated={}, pipe={}",
            runtime.platform.is_current_process_elevated(),
            runtime.pipe_name
        ));
        let _ = runtime.storage.insert_operation_log(&startup_log);

        Ok(runtime)
    }

    /// Runs all background monitoring loops and the secured Named Pipe IPC server
    /// until `shutdown_rx` emits `true`.
    pub async fn run_until_shutdown(
        self: Arc<Self>,
        shutdown_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let rt_proc = Arc::clone(&self);
        let mut rx_proc = shutdown_rx.clone();
        let proc_loop = tokio::spawn(async move {
            loop {
                let interval_ms = rt_proc.config.read().process_refresh_interval_ms;
                tokio::select! {
                    _ = rx_proc.changed() => {
                        if *rx_proc.borrow() { break; }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(interval_ms)) => {
                        let rt_inner = Arc::clone(&rt_proc);
                        let _ = tokio::task::spawn_blocking(move || rt_inner.tick_processes_and_rules()).await;
                    }
                }
            }
        });

        let rt_sys = Arc::clone(&self);
        let mut rx_sys = shutdown_rx.clone();
        let sys_loop = tokio::spawn(async move {
            let mut flush_ticks: u64 = 0;
            loop {
                let interval_ms = rt_sys.config.read().system_refresh_interval_ms;
                tokio::select! {
                    _ = rx_sys.changed() => {
                        if *rx_sys.borrow() { break; }
                    }
                    _ = tokio::time::sleep(Duration::from_millis(interval_ms)) => {
                        flush_ticks += 1;
                        let rt_inner = Arc::clone(&rt_sys);
                        let should_flush = flush_ticks % 10 == 0;
                        let should_purge = flush_ticks % 3600 == 0;
                        let _ = tokio::task::spawn_blocking(move || {
                            rt_inner.tick_system_and_memory(should_flush, should_purge);
                        }).await;
                    }
                }
            }
        });

        let ipc_server = IpcServer::new(self.pipe_name.clone());
        let ipc_res = ipc_server.run(Arc::clone(&self), shutdown_rx).await;

        let _ = proc_loop.await;
        let _ = sys_loop.await;

        // Flush any remaining buffered telemetry & logs cleanly on shutdown.
        let _ = self.batch_buffer.flush(&self.storage);
        let stop_log = OperationLogEntry::new("service", "service_stopped", "service");
        let _ = self.storage.insert_operation_log(&stop_log);

        ipc_res
    }

    fn tick_processes_and_rules(&self) {
        if let Err(err) = self.process_mgr.refresh() {
            tracing::warn!(error = %err, "Process enumeration tick failed");
            return;
        }

        let procs = self.process_mgr.list_processes();
        let cfg = self.config.read().clone();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let sys_cpu_pct = self
            .system_monitor
            .last_snapshot()
            .map(|s| s.total_cpu_usage_pct)
            .unwrap_or(0.0);

        // Resolve effective foreground PID: prefer fresh GUI-reported PID (for Session 0 service).
        let override_fg_pid = self.effective_reported_foreground_pid(now_ms);

        // Evaluate automated process rules + dynamic CPU scheduler.
        let (rule_logs, saved_states) = self.rule_engine.evaluate_tick(
            now_ms,
            sys_cpu_pct,
            &procs,
            cfg.rules_auto_apply,
            &cfg.dynamic_scheduler,
            override_fg_pid,
            &self.platform,
            &self.platform,
            &self.process_mgr,
            &self.memory_mgr,
        );

        for s in saved_states {
            let _ = self.storage.save_process_state(&s);
        }
        for l in rule_logs {
            self.batch_buffer.push_log(l);
        }

        // Evaluate Watchdog rules (CPU/Memory sustained alerts & actions).
        let (_wd_alerts, wd_logs, wd_saved) =
            self.watchdog
                .evaluate_tick(now_ms, &procs, &self.process_mgr, &self.memory_mgr);
        for s in wd_saved {
            let _ = self.storage.save_process_state(&s);
        }
        for l in wd_logs {
            self.batch_buffer.push_log(l);
        }

        // Evaluate Performance / Game mode automatic transitions.
        let (mode_logs, mode_saved) = self.mode_controller.tick(
            &procs,
            &self.platform,
            &self.platform,
            &self.process_mgr,
        );
        for s in mode_saved {
            let _ = self.storage.save_process_state(&s);
        }
        for l in mode_logs {
            self.batch_buffer.push_log(l);
        }

        // Record top 5 active processes for process_history (lightweight aggregation).
        let mut sorted = procs;
        sorted.sort_by(|a, b| {
            b.cpu_usage_normalized_pct
                .total_cmp(&a.cpu_usage_normalized_pct)
        });
        for p in sorted.into_iter().take(5) {
            if p.cpu_usage_normalized_pct >= 1.0 {
                self.batch_buffer.push_process(ProcessHistoryRow {
                    timestamp_ms: now_ms,
                    pid: p.pid,
                    process_name: p.name,
                    cpu_normalized_pct: p.cpu_usage_normalized_pct,
                    working_set_bytes: p.working_set_bytes,
                    private_bytes: p.private_bytes,
                });
            }
        }
    }

    fn tick_system_and_memory(&self, should_flush: bool, should_purge: bool) {
        let cfg = self.config.read().clone();
        let procs = self.process_mgr.list_processes();
        let flags = MonitorAutomationFlags {
            active_performance_mode: self.mode_controller.active_mode_id(),
            rules_auto_apply: cfg.rules_auto_apply,
            dynamic_scheduler_enabled: cfg.dynamic_scheduler.enabled,
            dynamic_scheduler_dry_run: cfg.dynamic_scheduler.dry_run,
            auto_memory_clean_enabled: cfg.auto_memory_clean.enabled,
        };

        if let Ok(snap) = self.system_monitor.collect_snapshot(&procs, &flags) {
            self.batch_buffer.push_system(SystemHistoryPoint {
                timestamp_ms: snap.timestamp_ms,
                cpu_usage_pct: snap.total_cpu_usage_pct,
                memory_usage_pct: snap.memory.memory_load_pct,
                disk_usage_pct: snap.total_disk_usage_pct,
                process_count: snap.process_count as u32,
            });
            self.batch_buffer
                .push_memory(optimizer_core::MemoryHistoryPoint {
                    timestamp_ms: snap.memory.timestamp_ms,
                    total_physical_bytes: snap.memory.total_physical_bytes,
                    used_physical_bytes: snap.memory.used_physical_bytes,
                    available_physical_bytes: snap.memory.available_physical_bytes,
                    memory_load_pct: snap.memory.memory_load_pct,
                    commit_total_bytes: snap.memory.commit_total_bytes,
                    system_cache_bytes: snap.memory.system_cache_bytes,
                });

            // Evaluate conservative automatic memory cleaning (default OFF).
            let clean_results = self.memory_mgr.tick_auto_clean(
                snap.timestamp_ms,
                &snap.memory,
                &procs,
                &cfg.auto_memory_clean,
            );
            for (_res, log) in clean_results {
                self.batch_buffer.push_log(log);
            }
        }

        if should_flush {
            if let Err(e) = self.batch_buffer.flush(&self.storage) {
                tracing::warn!(error = %e, "Batched SQLite flush failed");
            }
        } else {
            let _ = self.batch_buffer.flush_if_needed(&self.storage);
        }

        if should_purge {
            if let Err(e) = self.storage.purge_old_data(cfg.history_retention_days) {
                tracing::warn!(error = %e, "Retention cleanup failed");
            }
        }
    }

    fn effective_reported_foreground_pid(&self, now_ms: i64) -> Option<u32> {
        let guard = self.reported_foreground.read();
        match *guard {
            Some((pid, reported_at_ms)) if pid != 0 && now_ms.saturating_sub(reported_at_ms) <= 6_000 => {
                Some(pid)
            }
            _ => None,
        }
    }

    fn dispatch_command(&self, client: &ClientIdentity, req: &IpcRequest) -> Result<Value> {
        let actor = client
            .username
            .as_deref()
            .map(|u| format!("ipc:{u}(pid:{})", client.pid))
            .unwrap_or_else(|| format!("ipc:pid:{}", client.pid));

        // Security audit for mutating IPC calls.
        if req.command.is_mutating() {
            tracing::info!(
                command = ?req.command,
                client_pid = client.pid,
                client_user = ?client.username,
                elevated = client.is_elevated,
                "Authorized IPC mutation request"
            );
        }

        match req.command {
            IpcCommand::Ping => Ok(json!({
                "pong": true,
                "version": env!("CARGO_PKG_VERSION"),
                "uptime_secs": self.started_at.elapsed().as_secs()
            })),

            IpcCommand::GetServiceStatus => {
                let cfg = self.config.read().clone();
                let sched = self.rule_engine.scheduler_snapshot(&cfg.dynamic_scheduler);
                let scm = crate::scm::query_service_status();
                let status = ServiceStatusInfo {
                    connected_to_service: true,
                    service_installed: scm.installed,
                    service_running: true,
                    service_version: env!("CARGO_PKG_VERSION").to_string(),
                    is_elevated: self.platform.is_current_process_elevated(),
                    mode: "service".to_string(),
                    pipe_name: self.pipe_name.clone(),
                    uptime_secs: self.started_at.elapsed().as_secs(),
                    active_rules_count: self
                        .rule_engine
                        .list_rules()
                        .iter()
                        .filter(|r| r.enabled)
                        .count(),
                    throttled_processes_count: sched.throttled_count,
                    dynamic_scheduler_enabled: sched.enabled,
                    dynamic_scheduler_dry_run: sched.dry_run,
                    active_performance_mode: self.mode_controller.active_mode_id(),
                    foreground_pid_synced: self
                        .effective_reported_foreground_pid(chrono::Utc::now().timestamp_millis())
                        .is_some(),
                };
                Ok(serde_json::to_value(status)?)
            }

            IpcCommand::GetSystemStaticInfo => {
                Ok(serde_json::to_value(self.system_monitor.static_info())?)
            }

            IpcCommand::GetSystemSnapshot => {
                let snap = match self.system_monitor.last_snapshot() {
                    Some(s) => s,
                    None => {
                        let procs = self.process_mgr.list_processes();
                        let cfg = self.config.read().clone();
                        let flags = MonitorAutomationFlags {
                            active_performance_mode: self.mode_controller.active_mode_id(),
                            rules_auto_apply: cfg.rules_auto_apply,
                            dynamic_scheduler_enabled: cfg.dynamic_scheduler.enabled,
                            dynamic_scheduler_dry_run: cfg.dynamic_scheduler.dry_run,
                            auto_memory_clean_enabled: cfg.auto_memory_clean.enabled,
                        };
                        self.system_monitor.collect_snapshot(&procs, &flags)?
                    }
                };
                Ok(serde_json::to_value(snap)?)
            }

            IpcCommand::GetSystemHistory => {
                #[derive(Deserialize, Default)]
                struct Args {
                    #[serde(default)]
                    since_ms: i64,
                    #[serde(default = "default_limit")]
                    limit: usize,
                }
                fn default_limit() -> usize {
                    240
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                let mut rows = self.storage.query_system_history(args.since_ms, args.limit)?;
                if rows.is_empty() {
                    rows = self.system_monitor.recent_history();
                }
                Ok(serde_json::to_value(rows)?)
            }

            IpcCommand::GetMemoryInfo => {
                let mem = self.memory_mgr.query_system_memory()?;
                Ok(serde_json::to_value(mem)?)
            }

            IpcCommand::GetMemoryHistory => {
                #[derive(Deserialize, Default)]
                struct Args {
                    #[serde(default)]
                    since_ms: i64,
                    #[serde(default = "default_limit")]
                    limit: usize,
                }
                fn default_limit() -> usize {
                    240
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                let mut rows = self.storage.query_memory_history(args.since_ms, args.limit)?;
                if rows.is_empty() {
                    rows = self.memory_mgr.recent_history();
                }
                Ok(serde_json::to_value(rows)?)
            }

            IpcCommand::GetMemoryCleanHistory => {
                Ok(serde_json::to_value(self.memory_mgr.clean_history())?)
            }

            IpcCommand::GetAdvancedMemoryCapabilities => {
                Ok(serde_json::to_value(self.memory_mgr.advanced_capabilities())?)
            }

            IpcCommand::GetProcessList => {
                Ok(serde_json::to_value(self.process_mgr.list_processes())?)
            }

            IpcCommand::GetProcessDetail => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let rules = self.rule_engine.list_rules();
                let matching_ids = match self.process_mgr.find_by_pid(args.pid) {
                    Some(proc_info) => optimizer_core::find_matching_rules(&rules, &proc_info, None)
                        .into_iter()
                        .map(|r| r.rule_id.clone())
                        .collect(),
                    None => Vec::new(),
                };
                let detail = self.process_mgr.get_process_detail(args.pid, matching_ids)?;
                Ok(serde_json::to_value(detail)?)
            }

            IpcCommand::SetProcessPriority => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                    priority: PriorityClass,
                    #[serde(default)]
                    confirm_dangerous_realtime: bool,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let (verified, log, saved) = self.process_mgr.set_priority(
                    args.pid,
                    args.priority,
                    args.confirm_dangerous_realtime,
                    "manual",
                    &actor,
                )?;
                if let Some(s) = saved {
                    let _ = self.storage.save_process_state(&s);
                }
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "verified_priority": verified }))
            }

            IpcCommand::SetProcessCpuSets => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                    cpu_set_ids: Vec<u32>,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let (verified, log, saved) =
                    self.process_mgr
                        .set_cpu_sets(args.pid, &args.cpu_set_ids, "manual", &actor)?;
                if let Some(s) = saved {
                    let _ = self.storage.save_process_state(&s);
                }
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(verified)?)
            }

            IpcCommand::RestoreProcessOriginal => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let proc_id = self.process_mgr.find_by_pid(args.pid).map(|p| p.identity);
                let log = self.process_mgr.restore_original(args.pid, &actor)?;
                if let Some(id) = proc_id {
                    let _ = self.storage.delete_process_state(id);
                }
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::TerminateProcess => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let log = self.process_mgr.terminate_process(args.pid, &actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::SuspendProcess => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let log = self.process_mgr.suspend_process(args.pid, &actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::ResumeProcess => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let log = self.process_mgr.resume_process(args.pid, &actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::CleanProcessWorkingSet => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let proc_info = self
                    .process_mgr
                    .find_by_pid(args.pid)
                    .ok_or(OptimizerError::ProcessNotFound { pid: args.pid })?;
                let (res, log) = self.memory_mgr.clean_process_working_set(
                    proc_info.identity,
                    &proc_info.name,
                    proc_info.is_critical,
                    false,
                    &actor,
                );
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(res)?)
            }

            IpcCommand::CleanAllUserWorkingSets => {
                #[derive(Deserialize, Default)]
                struct Args {
                    #[serde(default = "default_min_ws_mb")]
                    min_working_set_mb: u64,
                }
                fn default_min_ws_mb() -> u64 {
                    8
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                let procs = self.process_mgr.list_processes();
                let excluded = self.config.read().auto_memory_clean.excluded_processes.clone();
                let (res, log) = self.memory_mgr.clean_all_user_working_sets(
                    &procs,
                    &excluded,
                    args.min_working_set_mb.saturating_mul(1024 * 1024),
                    &actor,
                );
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(res)?)
            }

            IpcCommand::ListRules => Ok(serde_json::to_value(self.rule_engine.list_rules())?),

            IpcCommand::UpsertRule => {
                let mut rule: ProcessRule = serde_json::from_value(req.payload.clone())?;
                validate_rule(&rule)?;
                rule.updated_at = chrono::Utc::now().timestamp_millis();
                if rule.created_at == 0 {
                    rule.created_at = rule.updated_at;
                }
                self.storage.upsert_rule(&rule)?;
                let all_rules = self.storage.list_rules()?;
                let restore_logs =
                    self.rule_engine
                        .sync_rules(all_rules, &self.platform, &self.process_mgr);
                for l in restore_logs {
                    let _ = self.storage.insert_operation_log(&l);
                }
                let mut log = OperationLogEntry::new("rule", "upsert_rule", &actor);
                log.target_process = Some(rule.process_name.clone());
                log.after_value = Some(rule.rule_name.clone());
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(rule)?)
            }

            IpcCommand::DeleteRule => {
                #[derive(Deserialize)]
                struct Args {
                    rule_id: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let deleted = self.storage.delete_rule(&args.rule_id)?;
                let all_rules = self.storage.list_rules()?;
                let restore_logs =
                    self.rule_engine
                        .sync_rules(all_rules, &self.platform, &self.process_mgr);
                for l in restore_logs {
                    let _ = self.storage.insert_operation_log(&l);
                }
                let mut log = OperationLogEntry::new("rule", "delete_rule", &actor);
                log.before_value = Some(args.rule_id);
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "deleted": deleted }))
            }

            IpcCommand::GetRuleConflicts => {
                Ok(serde_json::to_value(self.rule_engine.detect_conflicts())?)
            }

            IpcCommand::GetSchedulerSnapshot => {
                let cfg = self.config.read().dynamic_scheduler.clone();
                Ok(serde_json::to_value(
                    self.rule_engine.scheduler_snapshot(&cfg),
                )?)
            }

            IpcCommand::ListWatchdogRules => Ok(serde_json::to_value(self.watchdog.list_rules())?),

            IpcCommand::UpsertWatchdogRule => {
                let mut rule: WatchdogRule = serde_json::from_value(req.payload.clone())?;
                validate_watchdog_rule(&rule)?;
                rule.updated_at = chrono::Utc::now().timestamp_millis();
                if rule.created_at == 0 {
                    rule.created_at = rule.updated_at;
                }
                self.storage.upsert_watchdog_rule(&rule)?;
                self.watchdog.set_rules(self.storage.list_watchdog_rules()?);
                let mut log = OperationLogEntry::new("watchdog", "upsert_watchdog_rule", &actor);
                log.target_process = Some(rule.process_name.clone());
                log.after_value = Some(rule.name.clone());
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(rule)?)
            }

            IpcCommand::DeleteWatchdogRule => {
                #[derive(Deserialize)]
                struct Args {
                    id: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let deleted = self.storage.delete_watchdog_rule(&args.id)?;
                self.watchdog.set_rules(self.storage.list_watchdog_rules()?);
                let mut log = OperationLogEntry::new("watchdog", "delete_watchdog_rule", &actor);
                log.before_value = Some(args.id);
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "deleted": deleted }))
            }

            IpcCommand::GetWatchdogAlerts => {
                Ok(serde_json::to_value(self.watchdog.recent_alerts())?)
            }

            IpcCommand::ListPerformanceProfiles => Ok(serde_json::to_value(
                self.mode_controller.list_profiles(),
            )?),

            IpcCommand::UpsertPerformanceProfile => {
                let profile: PerformanceProfile = serde_json::from_value(req.payload.clone())?;
                self.storage.upsert_performance_profile(&profile)?;
                let all = self.storage.list_performance_profiles()?;
                self.mode_controller.set_profiles(all);
                Ok(serde_json::to_value(profile)?)
            }

            IpcCommand::DeletePerformanceProfile => {
                #[derive(Deserialize)]
                struct Args {
                    id: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let deleted = self.storage.delete_performance_profile(&args.id)?;
                let all = self.storage.list_performance_profiles()?;
                self.mode_controller.set_profiles(all);
                Ok(json!({ "deleted": deleted }))
            }

            IpcCommand::ActivatePerformanceMode => {
                #[derive(Deserialize)]
                struct Args {
                    id: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let procs = self.process_mgr.list_processes();
                let (logs, saved) = self.mode_controller.activate_mode(
                    &args.id,
                    &procs,
                    &self.platform,
                    &self.platform,
                    &self.process_mgr,
                    &actor,
                )?;
                for s in saved {
                    let _ = self.storage.save_process_state(&s);
                }
                for l in logs {
                    let _ = self.storage.insert_operation_log(&l);
                }
                {
                    let mut cfg = self.config.write();
                    cfg.active_performance_mode = args.id.clone();
                    let _ = self.storage.save_app_config(&cfg);
                    let _ = cfg.save_to_file(&self.paths.config_file);
                }
                Ok(json!({ "active_mode": args.id }))
            }

            IpcCommand::ListPowerPlans => {
                Ok(serde_json::to_value(self.platform.list_power_plans()?)?)
            }

            IpcCommand::SetActivePowerPlan => {
                #[derive(Deserialize)]
                struct Args {
                    guid: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let active = self.platform.set_active_power_plan(&args.guid)?;
                let mut log = OperationLogEntry::new("performance_mode", "set_power_plan", &actor);
                log.after_value = Some(active.clone());
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "active_guid": active }))
            }

            IpcCommand::GetOperationLogs => {
                #[derive(Deserialize, Default)]
                struct Args {
                    category: Option<String>,
                    since_ms: Option<i64>,
                    search: Option<String>,
                    #[serde(default = "default_log_limit")]
                    limit: usize,
                }
                fn default_log_limit() -> usize {
                    300
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                // Flush pending logs before querying so UI sees the very latest entries.
                let _ = self.batch_buffer.flush(&self.storage);
                let logs = self.storage.query_operation_logs(
                    args.category.as_deref(),
                    args.since_ms,
                    args.search.as_deref(),
                    args.limit,
                )?;
                Ok(serde_json::to_value(logs)?)
            }

            IpcCommand::ExportLogsCsv => {
                #[derive(Deserialize, Default)]
                struct Args {
                    category: Option<String>,
                    since_ms: Option<i64>,
                    search: Option<String>,
                    #[serde(default = "default_csv_limit")]
                    limit: usize,
                }
                fn default_csv_limit() -> usize {
                    5000
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                let _ = self.batch_buffer.flush(&self.storage);
                let csv = self.storage.export_logs_csv(
                    args.category.as_deref(),
                    args.since_ms,
                    args.search.as_deref(),
                    args.limit,
                )?;
                Ok(json!({ "csv": csv }))
            }

            IpcCommand::ReportForegroundPid => {
                #[derive(Deserialize)]
                struct Args {
                    pid: Option<u32>,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let now_ms = chrono::Utc::now().timestamp_millis();
                *self.reported_foreground.write() = args.pid.filter(|&p| p != 0).map(|p| (p, now_ms));
                Ok(json!({ "accepted": true, "session_id": client.session_id }))
            }

            IpcCommand::GetAppConfig => Ok(serde_json::to_value(self.config.read().clone())?),

            IpcCommand::UpdateAppConfig => {
                let mut next: AppConfig = serde_json::from_value(req.payload.clone())?;
                next.normalize();
                self.storage.save_app_config(&next)?;
                next.save_to_file(&self.paths.config_file)?;
                *self.config.write() = next.clone();
                let log = OperationLogEntry::new("service", "update_config", &actor);
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(next)?)
            }

            IpcCommand::PurgeOldData => {
                let days = self.config.read().history_retention_days;
                let purged = self.storage.purge_old_data(days)?;
                Ok(json!({ "deleted_rows": purged }))
            }

            IpcCommand::ExportDataJson => {
                let _ = self.batch_buffer.flush(&self.storage);
                let cfg = self.config.read().clone();
                let exported = self.storage.export_json(&cfg)?;
                Ok(json!({ "json": exported }))
            }
        }
    }
}

impl IpcHandler for ServiceRuntime {
    fn handle_request(&self, client: &ClientIdentity, request: IpcRequest) -> IpcResponse {
        let req_id = request.request_id.clone();
        match self.dispatch_command(client, &request) {
            Ok(data) => IpcResponse::ok(req_id, data),
            Err(err) => {
                tracing::debug!(
                    command = ?request.command,
                    client_pid = client.pid,
                    error = %err,
                    "IPC request returned error"
                );
                IpcResponse::err(req_id, &err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_ipc::IpcClient;

    #[tokio::test]
    async fn end_to_end_service_runtime_over_secured_named_pipe() {
        let tmp_dir = std::env::temp_dir().join(format!("rso_srv_e2e_{}", std::process::id()));
        let paths = AppPaths::from_root(&tmp_dir);
        let pipe_name = format!(r"\\.\pipe\RustSystemOptimizer_E2E_{}", std::process::id());

        let runtime =
            ServiceRuntime::initialize(paths, Some(pipe_name.clone())).expect("init runtime");
        let (tx, rx) = watch::channel(false);
        let srv_handle = tokio::spawn(async move {
            runtime
                .run_until_shutdown(rx)
                .await
                .expect("service runtime exit cleanly");
        });

        tokio::time::sleep(Duration::from_millis(150)).await;

        let client = IpcClient::new(pipe_name, Duration::from_secs(5));

        // 1. Ping & Service Status
        let status = client
            .send_command(IpcCommand::GetServiceStatus, Value::Null)
            .await
            .expect("GetServiceStatus");
        assert_eq!(status["connected_to_service"], json!(true));
        assert_eq!(status["mode"], json!("service"));

        // 2. System snapshot & Process list
        let snap = client
            .send_command(IpcCommand::GetSystemSnapshot, Value::Null)
            .await
            .expect("GetSystemSnapshot");
        assert!(snap["process_count"].as_u64().unwrap_or(0) > 0);
        assert!(snap["memory"]["total_physical_bytes"].as_u64().unwrap_or(0) > 0);

        let procs = client
            .send_command(IpcCommand::GetProcessList, Value::Null)
            .await
            .expect("GetProcessList");
        assert!(procs.as_array().map(|a| !a.is_empty()).unwrap_or(false));

        // 3. Create & list rule via IPC -> persisted to SQLite
        let mut rule = ProcessRule::new("E2E Encoder Rule", "sample_encoder.exe");
        rule.priority = Some(PriorityClass::BelowNormal);
        client
            .send_command(IpcCommand::UpsertRule, serde_json::to_value(&rule).unwrap())
            .await
            .expect("UpsertRule");

        let rules = client
            .send_command(IpcCommand::ListRules, Value::Null)
            .await
            .expect("ListRules");
        assert_eq!(rules.as_array().unwrap().len(), 1);

        // 4. Report interactive foreground PID for Session 0 protection & verify sync status
        let fg_ack = client
            .send_command(
                IpcCommand::ReportForegroundPid,
                json!({ "pid": std::process::id() }),
            )
            .await
            .expect("ReportForegroundPid");
        assert_eq!(fg_ack["accepted"], json!(true));
        let status2 = client
            .send_command(IpcCommand::GetServiceStatus, Value::Null)
            .await
            .expect("GetServiceStatus after fg report");
        assert_eq!(status2["foreground_pid_synced"], json!(true));

        // 5. Operation logs recorded + CSV export
        let logs = client
            .send_command(IpcCommand::GetOperationLogs, json!({ "limit": 20 }))
            .await
            .expect("GetOperationLogs");
        assert!(logs.as_array().map(|a| !a.is_empty()).unwrap_or(false));

        let csv_resp = client
            .send_command(IpcCommand::ExportLogsCsv, json!({ "limit": 50 }))
            .await
            .expect("ExportLogsCsv");
        assert!(csv_resp["csv"].as_str().unwrap_or("").contains("category,action"));

        // 5b. Watchdog rule CRUD via IPC
        let wd = WatchdogRule::new(
            "E2E RAM Watchdog",
            "chrome.exe",
            optimizer_core::WatchdogMetric::WorkingSetMb,
            4096.0,
            optimizer_core::WatchdogAction::NotifyOnly,
        );
        client
            .send_command(IpcCommand::UpsertWatchdogRule, serde_json::to_value(&wd).unwrap())
            .await
            .expect("UpsertWatchdogRule");
        let wds = client
            .send_command(IpcCommand::ListWatchdogRules, Value::Null)
            .await
            .expect("ListWatchdogRules");
        assert_eq!(wds.as_array().unwrap().len(), 1);

        // 6. Clean shutdown
        let _ = tx.send(true);
        let _ = srv_handle.await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
