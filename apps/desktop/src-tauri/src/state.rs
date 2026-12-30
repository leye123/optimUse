//! Desktop application state managing:
//! - Primary Named Pipe IPC connection to `SystemOptimizerService.exe`
//! - Transparent standalone local-engine fallback when the Windows service is not installed/running
//! - Incremental `process-delta` & `system-snapshot` event streaming to Vue 3 frontend

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use optimizer_common::{utc_now_ms, AppConfig, AppPaths, MonotonicClock, OptimizerError, Result};
use optimizer_core::{
    rules::validate_rule, validate_watchdog_rule, AdvancedMemoryCapabilities,
    BulkWorkingSetCleanResult, CpuAffinityInfo, DynamicSchedulerSnapshot, MemoryHistoryPoint,
    MetricStatus, OperationLogEntry, PerformanceProfile, PowerPlanInfo, PowerPlatform,
    PriorityClass, ProcessDeltaUpdate, ProcessDetail, ProcessIdentity, ProcessInfo,
    ProcessPlatform, ProcessRule, RuleConflict, ServiceStatusInfo, SystemHistoryPoint,
    SystemMemoryInfo, SystemPlatform, SystemSnapshot, SystemStaticInfo, WatchdogAlertEvent,
    WatchdogRule, WorkingSetCleanResult,
};
use optimizer_ipc::{IpcClient, IpcCommand, DEFAULT_PIPE_NAME};
use optimizer_memory::MemoryManager;
use optimizer_monitor::{MonitorAutomationFlags, SystemMonitor};
use optimizer_process::ProcessManager;
use optimizer_rules::{PerformanceModeController, RuleEngine, WatchdogExecutor};
use optimizer_storage::{HistoryBatchBuffer, StorageRepository};
use optimizer_windows::WindowsPlatform;
use parking_lot::{Mutex, RwLock};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

const SERVICE_NAME: &str = "RustSystemOptimizerService";

/// Embedded user-space engine used gracefully when `SystemOptimizerService.exe` is not running.
pub struct LocalEngine {
    paths: AppPaths,
    started_at: Instant,
    clock: MonotonicClock,
    pub platform: Arc<WindowsPlatform>,
    pub process_mgr: Arc<ProcessManager<WindowsPlatform>>,
    pub memory_mgr: Arc<MemoryManager<WindowsPlatform>>,
    pub system_monitor: Arc<SystemMonitor<WindowsPlatform, WindowsPlatform>>,
    pub rule_engine: Arc<RuleEngine>,
    pub watchdog: Arc<WatchdogExecutor>,
    pub mode_controller: Arc<PerformanceModeController>,
    pub storage: Arc<StorageRepository>,
    pub batch_buffer: Arc<HistoryBatchBuffer>,
    pub config: RwLock<AppConfig>,
}

impl LocalEngine {
    pub fn initialize(paths: AppPaths) -> Result<Self> {
        paths.ensure_dirs()?;
        let storage = Arc::new(StorageRepository::open(&paths.database_file)?);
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

        process_mgr.load_saved_states(storage.load_saved_process_states()?);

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

        let _ = process_mgr.refresh();

        Ok(Self {
            paths,
            started_at: Instant::now(),
            clock: MonotonicClock::new(),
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
        })
    }

    pub fn tick_local(&self, flush_db: bool) -> (Option<SystemSnapshot>, Option<ProcessDeltaUpdate>) {
        let delta = self.process_mgr.refresh().ok();
        let procs = self.process_mgr.list_processes();
        let cfg = self.config.read().clone();
        let mono_ms = self.clock.now_ms();
        let wall_ms = utc_now_ms();

        let flags = MonitorAutomationFlags {
            active_performance_mode: self.mode_controller.active_mode_id(),
            rules_auto_apply: cfg.rules_auto_apply,
            dynamic_scheduler_enabled: cfg.dynamic_scheduler.enabled,
            dynamic_scheduler_dry_run: cfg.dynamic_scheduler.dry_run,
            auto_memory_clean_enabled: cfg.auto_memory_clean.enabled,
        };

        let snapshot = match self.system_monitor.collect_snapshot(&procs, &flags) {
            Ok(s) => Some(s),
            Err(err) => {
                self.system_monitor.record_collection_error(err.to_string());
                None
            }
        };

        let max_stale = Duration::from_millis(
            cfg.system_refresh_interval_ms
                .saturating_mul(4)
                .clamp(5_000, 30_000),
        );
        let cpu_metric = self.system_monitor.cpu_metric_status(max_stale);

        let (rule_logs, saved_states) = self.rule_engine.evaluate_tick(
            mono_ms,
            &cpu_metric,
            &procs,
            cfg.rules_auto_apply,
            &cfg.dynamic_scheduler,
            None,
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

        let (_wd_alerts, wd_logs, wd_saved) = self.watchdog.evaluate_tick(
            mono_ms,
            wall_ms,
            &procs,
            &self.process_mgr,
            &self.memory_mgr,
        );
        for s in wd_saved {
            let _ = self.storage.save_process_state(&s);
        }
        for l in wd_logs {
            self.batch_buffer.push_log(l);
        }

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

        if let Some(snap) = &snapshot {
            let clean_results = self.memory_mgr.tick_auto_clean(
                mono_ms,
                &snap.memory,
                &procs,
                &cfg.auto_memory_clean,
            );
            for (_res, log) in clean_results {
                self.batch_buffer.push_log(log);
            }

            self.batch_buffer.push_system(SystemHistoryPoint {
                timestamp_ms: snap.timestamp_ms,
                cpu_usage_pct: snap.total_cpu_usage_pct,
                memory_usage_pct: snap.memory.memory_load_pct,
                disk_usage_pct: snap.total_disk_usage_pct,
                process_count: snap.process_count as u32,
            });
            self.batch_buffer.push_memory(MemoryHistoryPoint {
                timestamp_ms: snap.memory.timestamp_ms,
                total_physical_bytes: snap.memory.total_physical_bytes,
                used_physical_bytes: snap.memory.used_physical_bytes,
                available_physical_bytes: snap.memory.available_physical_bytes,
                memory_load_pct: snap.memory.memory_load_pct,
                commit_total_bytes: snap.memory.commit_total_bytes,
                system_cache_bytes: snap.memory.system_cache_bytes,
            });
        }

        if flush_db {
            let _ = self.batch_buffer.flush(&self.storage);
        }

        (snapshot, delta)
    }
}

/// Shared Tauri managed state.
pub struct AppState {
    pub ipc: Arc<IpcClient>,
    pub service_connected: AtomicBool,
    pub local: Arc<LocalEngine>,
    /// Last emitted process map used to synthesize incremental deltas even when pulling from IPC.
    prev_ipc_processes: Mutex<HashMap<ProcessIdentity, ProcessInfo>>,
}

impl AppState {
    pub fn initialize(paths: AppPaths) -> Result<Self> {
        let local = Arc::new(LocalEngine::initialize(paths)?);
        let ipc = Arc::new(IpcClient::new(DEFAULT_PIPE_NAME, Duration::from_secs(3)));

        Ok(Self {
            ipc,
            service_connected: AtomicBool::new(false),
            local,
            prev_ipc_processes: Mutex::new(HashMap::new()),
        })
    }

    pub fn is_service_connected(&self) -> bool {
        self.service_connected.load(Ordering::Relaxed)
    }

    /// Directory under `%LocalAppData%\RustSystemOptimizer\updates` storing verified installers.
    pub fn updates_dir(&self) -> std::path::PathBuf {
        self.local.paths.root_dir.join("updates")
    }

    /// Reports the interactive desktop session's active foreground window PID to the Session 0
    /// background Windows Service so dynamic scheduling protects foreground games/apps accurately.
    pub async fn report_foreground_pid(&self, fg_pid: Option<u32>) {
        if !self.is_service_connected() {
            return;
        }
        let _ = self
            .try_ipc::<Value>(IpcCommand::ReportForegroundPid, json!({ "pid": fg_pid }))
            .await;
    }

    /// Probes the Named Pipe and updates connection state.
    pub async fn probe_service(&self) -> bool {
        let ok = self.ipc.ping().await;
        self.service_connected.store(ok, Ordering::Relaxed);
        ok
    }

    /// Helper: attempts an IPC call if connected (or probes lazily), marking disconnected on transport error.
    async fn try_ipc<T: DeserializeOwned>(&self, cmd: IpcCommand, payload: Value) -> Option<Result<T>> {
        if !self.is_service_connected() {
            return None;
        }
        match self.ipc.send_command(cmd, payload).await {
            Ok(val) => Some(serde_json::from_value(val).map_err(OptimizerError::Serialization)),
            Err(err) => {
                // Distinguish transport disconnection from application-level command error.
                let msg = err.to_string();
                if msg.contains("Cannot connect to service pipe")
                    || msg.contains("Timed out")
                    || msg.contains("broken pipe")
                    || msg.contains("I/O error")
                {
                    tracing::warn!(error = %err, "Lost connection to background service; switching to local fallback");
                    self.service_connected.store(false, Ordering::Relaxed);
                    None
                } else {
                    Some(Err(err))
                }
            }
        }
    }

    /// Collects one live tick (either from Service via IPC or from local fallback engine),
    /// computing an incremental `ProcessDeltaUpdate` to minimize GUI diff work.
    pub async fn collect_live_tick(
        &self,
        flush_db: bool,
    ) -> (Option<SystemSnapshot>, Option<ProcessDeltaUpdate>) {
        if self.is_service_connected() {
            let snap_opt = self
                .try_ipc::<SystemSnapshot>(IpcCommand::GetSystemSnapshot, Value::Null)
                .await
                .and_then(|r| r.ok());
            let procs_opt = self
                .try_ipc::<Vec<ProcessInfo>>(IpcCommand::GetProcessList, Value::Null)
                .await
                .and_then(|r| r.ok());

            if let (Some(snap), Some(procs)) = (snap_opt, procs_opt) {
                let delta = self.compute_ipc_delta(procs);
                return (Some(snap), Some(delta));
            }
        }

        let local = Arc::clone(&self.local);
        tokio::task::spawn_blocking(move || local.tick_local(flush_db))
            .await
            .unwrap_or((None, None))
    }

    fn compute_ipc_delta(&self, current: Vec<ProcessInfo>) -> ProcessDeltaUpdate {
        let mut prev = self.prev_ipc_processes.lock();
        let full_sync = prev.is_empty();
        let now_ms = chrono::Utc::now().timestamp_millis();

        let mut next_map = HashMap::with_capacity(current.len());
        let mut updated = Vec::new();

        for proc_info in current {
            let changed = match prev.get(&proc_info.identity) {
                None => true,
                Some(old) => old != &proc_info,
            };
            if full_sync || changed {
                updated.push(proc_info.clone());
            }
            next_map.insert(proc_info.identity, proc_info);
        }

        let removed: Vec<ProcessIdentity> = prev
            .keys()
            .filter(|id| !next_map.contains_key(id))
            .copied()
            .collect();

        let total_count = next_map.len();
        *prev = next_map;

        ProcessDeltaUpdate {
            updated,
            removed,
            total_count,
            timestamp_ms: now_ms,
            full_sync,
        }
    }

    // ---------- Unified Backend Operations (IPC -> Local Fallback) ----------

    pub async fn get_service_status(&self) -> Result<ServiceStatusInfo> {
        let client_elevated = self.local.platform.is_current_process_elevated();
        if let Some(res) = self
            .try_ipc::<ServiceStatusInfo>(IpcCommand::GetServiceStatus, Value::Null)
            .await
        {
            return res.map(|mut status| {
                // Report the interactive GUI client's real elevation so users accurately know
                // whether admin-only service mutations require relaunching GUI as Administrator.
                status.is_elevated = client_elevated;
                status
            });
        }
        let (installed, running) = query_scm_brief();
        let cfg = self.local.config.read().clone();
        let sched = self
            .local
            .rule_engine
            .scheduler_snapshot(&cfg.dynamic_scheduler);
        let max_stale = Duration::from_millis(
            cfg.system_refresh_interval_ms
                .saturating_mul(4)
                .clamp(5_000, 30_000),
        );
        let cpu_status = self.local.system_monitor.cpu_metric_status(max_stale);
        let monitor_detail = match &cpu_status {
            MetricStatus::Valid(_) => None,
            MetricStatus::Unavailable => Some("System CPU metric unavailable".to_string()),
            MetricStatus::Stale => Some("System CPU metric is stale".to_string()),
            MetricStatus::Error(e) => Some(e.clone()),
        };

        Ok(ServiceStatusInfo {
            connected_to_service: false,
            service_installed: installed,
            service_running: running,
            service_version: env!("CARGO_PKG_VERSION").to_string(),
            is_elevated: client_elevated,
            mode: "local_fallback".to_string(),
            pipe_name: self.ipc.pipe_name().to_string(),
            uptime_secs: self.local.started_at.elapsed().as_secs(),
            active_rules_count: self
                .local
                .rule_engine
                .list_rules()
                .iter()
                .filter(|r| r.enabled)
                .count(),
            throttled_processes_count: sched.throttled_count,
            dynamic_scheduler_enabled: sched.enabled,
            dynamic_scheduler_dry_run: sched.dry_run,
            active_performance_mode: self.local.mode_controller.active_mode_id(),
            foreground_pid_synced: false,
            monitor_healthy: cpu_status.is_valid(),
            monitor_status_detail: monitor_detail,
        })
    }

    pub async fn get_system_static_info(&self) -> Result<SystemStaticInfo> {
        if let Some(res) = self
            .try_ipc::<SystemStaticInfo>(IpcCommand::GetSystemStaticInfo, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.system_monitor.static_info())
    }

    pub async fn get_system_snapshot(&self) -> Result<SystemSnapshot> {
        if let Some(res) = self
            .try_ipc::<SystemSnapshot>(IpcCommand::GetSystemSnapshot, Value::Null)
            .await
        {
            return res;
        }
        if let Some(snap) = self.local.system_monitor.last_snapshot() {
            return Ok(snap);
        }
        let procs = self.local.process_mgr.list_processes();
        let cfg = self.local.config.read().clone();
        let flags = MonitorAutomationFlags {
            active_performance_mode: self.local.mode_controller.active_mode_id(),
            rules_auto_apply: cfg.rules_auto_apply,
            dynamic_scheduler_enabled: cfg.dynamic_scheduler.enabled,
            dynamic_scheduler_dry_run: cfg.dynamic_scheduler.dry_run,
            auto_memory_clean_enabled: cfg.auto_memory_clean.enabled,
        };
        self.local.system_monitor.collect_snapshot(&procs, &flags)
    }

    pub async fn get_system_history(&self, since_ms: i64, limit: usize) -> Result<Vec<SystemHistoryPoint>> {
        if let Some(res) = self
            .try_ipc::<Vec<SystemHistoryPoint>>(
                IpcCommand::GetSystemHistory,
                json!({ "since_ms": since_ms, "limit": limit }),
            )
            .await
        {
            return res;
        }
        let mut rows = self.local.storage.query_system_history(since_ms, limit)?;
        if rows.is_empty() {
            rows = self.local.system_monitor.recent_history();
        }
        Ok(rows)
    }

    pub async fn get_process_list(&self) -> Result<Vec<ProcessInfo>> {
        if let Some(res) = self
            .try_ipc::<Vec<ProcessInfo>>(IpcCommand::GetProcessList, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.process_mgr.list_processes())
    }

    pub async fn get_process_detail(&self, pid: u32) -> Result<ProcessDetail> {
        if let Some(res) = self
            .try_ipc::<ProcessDetail>(IpcCommand::GetProcessDetail, json!({ "pid": pid }))
            .await
        {
            return res;
        }
        let rules = self.local.rule_engine.list_rules();
        let matching = match self.local.process_mgr.find_by_pid(pid) {
            Some(p) => optimizer_core::find_matching_rules(&rules, &p, None)
                .into_iter()
                .map(|r| r.rule_id.clone())
                .collect(),
            None => Vec::new(),
        };
        self.local.process_mgr.get_process_detail(pid, matching)
    }

    pub async fn set_process_priority(
        &self,
        pid: u32,
        priority: PriorityClass,
        confirm_dangerous_realtime: bool,
    ) -> Result<PriorityClass> {
        if let Some(res) = self
            .try_ipc::<Value>(
                IpcCommand::SetProcessPriority,
                json!({
                    "pid": pid,
                    "priority": priority,
                    "confirm_dangerous_realtime": confirm_dangerous_realtime
                }),
            )
            .await
        {
            let v = res?;
            return serde_json::from_value(v["verified_priority"].clone())
                .map_err(OptimizerError::Serialization);
        }

        let (verified, log, saved) = self.local.process_mgr.set_priority(
            pid,
            priority,
            confirm_dangerous_realtime,
            "manual",
            "user",
        )?;
        if let Some(s) = saved {
            let _ = self.local.storage.save_process_state(&s);
        }
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(verified)
    }

    pub async fn set_process_cpu_sets(&self, pid: u32, cpu_set_ids: Vec<u32>) -> Result<CpuAffinityInfo> {
        if let Some(res) = self
            .try_ipc::<CpuAffinityInfo>(
                IpcCommand::SetProcessCpuSets,
                json!({ "pid": pid, "cpu_set_ids": cpu_set_ids }),
            )
            .await
        {
            return res;
        }
        let (verified, log, saved) =
            self.local
                .process_mgr
                .set_cpu_sets(pid, &cpu_set_ids, "manual", "user")?;
        if let Some(s) = saved {
            let _ = self.local.storage.save_process_state(&s);
        }
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(verified)
    }

    pub async fn restore_process_original(&self, pid: u32) -> Result<OperationLogEntry> {
        if let Some(res) = self
            .try_ipc::<OperationLogEntry>(IpcCommand::RestoreProcessOriginal, json!({ "pid": pid }))
            .await
        {
            return res;
        }
        let id = self.local.process_mgr.find_by_pid(pid).map(|p| p.identity);
        let log = self.local.process_mgr.restore_original(pid, "user")?;
        if let Some(identity) = id {
            let _ = self.local.storage.delete_process_state(identity);
        }
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(log)
    }

    pub async fn terminate_process(&self, pid: u32) -> Result<OperationLogEntry> {
        if let Some(res) = self
            .try_ipc::<OperationLogEntry>(IpcCommand::TerminateProcess, json!({ "pid": pid }))
            .await
        {
            return res;
        }
        let log = self.local.process_mgr.terminate_process(pid, "user")?;
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(log)
    }

    pub async fn suspend_process(&self, pid: u32) -> Result<OperationLogEntry> {
        if let Some(res) = self
            .try_ipc::<OperationLogEntry>(IpcCommand::SuspendProcess, json!({ "pid": pid }))
            .await
        {
            return res;
        }
        let log = self.local.process_mgr.suspend_process(pid, "user")?;
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(log)
    }

    pub async fn resume_process(&self, pid: u32) -> Result<OperationLogEntry> {
        if let Some(res) = self
            .try_ipc::<OperationLogEntry>(IpcCommand::ResumeProcess, json!({ "pid": pid }))
            .await
        {
            return res;
        }
        let log = self.local.process_mgr.resume_process(pid, "user")?;
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(log)
    }

    /// Always runs in the interactive GUI session (Windows Service Session 0 cannot open Explorer UI).
    pub async fn open_process_folder(&self, pid: u32) -> Result<()> {
        let exe_path = if let Ok(detail) = self.get_process_detail(pid).await {
            detail.info.exe_path
        } else {
            self.local.process_mgr.find_by_pid(pid).and_then(|p| p.exe_path)
        };
        let path = exe_path.ok_or_else(|| OptimizerError::AccessDenied {
            target: format!("pid:{pid}"),
            detail: "Executable path unavailable".to_string(),
        })?;
        self.local.platform.open_process_folder(&path)
    }

    pub async fn get_memory_info(&self) -> Result<SystemMemoryInfo> {
        if let Some(res) = self
            .try_ipc::<SystemMemoryInfo>(IpcCommand::GetMemoryInfo, Value::Null)
            .await
        {
            return res;
        }
        self.local.memory_mgr.query_system_memory()
    }

    pub async fn get_memory_history(&self, since_ms: i64, limit: usize) -> Result<Vec<MemoryHistoryPoint>> {
        if let Some(res) = self
            .try_ipc::<Vec<MemoryHistoryPoint>>(
                IpcCommand::GetMemoryHistory,
                json!({ "since_ms": since_ms, "limit": limit }),
            )
            .await
        {
            return res;
        }
        let mut rows = self.local.storage.query_memory_history(since_ms, limit)?;
        if rows.is_empty() {
            rows = self.local.memory_mgr.recent_history();
        }
        Ok(rows)
    }

    pub async fn get_memory_clean_history(&self) -> Result<Vec<WorkingSetCleanResult>> {
        if let Some(res) = self
            .try_ipc::<Vec<WorkingSetCleanResult>>(IpcCommand::GetMemoryCleanHistory, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.memory_mgr.clean_history())
    }

    pub async fn get_advanced_memory_capabilities(&self) -> Result<AdvancedMemoryCapabilities> {
        if let Some(res) = self
            .try_ipc::<AdvancedMemoryCapabilities>(
                IpcCommand::GetAdvancedMemoryCapabilities,
                Value::Null,
            )
            .await
        {
            return res;
        }
        Ok(self.local.memory_mgr.advanced_capabilities())
    }

    pub async fn clean_process_working_set(&self, pid: u32) -> Result<WorkingSetCleanResult> {
        if let Some(res) = self
            .try_ipc::<WorkingSetCleanResult>(
                IpcCommand::CleanProcessWorkingSet,
                json!({ "pid": pid }),
            )
            .await
        {
            return res;
        }
        let proc_info = self
            .local
            .process_mgr
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;
        let (res, log) = self.local.memory_mgr.clean_process_working_set(
            proc_info.identity,
            &proc_info.name,
            proc_info.is_critical,
            false,
            "user",
        );
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(res)
    }

    pub async fn clean_all_user_working_sets(
        &self,
        min_working_set_mb: u64,
    ) -> Result<BulkWorkingSetCleanResult> {
        if let Some(res) = self
            .try_ipc::<BulkWorkingSetCleanResult>(
                IpcCommand::CleanAllUserWorkingSets,
                json!({ "min_working_set_mb": min_working_set_mb }),
            )
            .await
        {
            return res;
        }
        let procs = self.local.process_mgr.list_processes();
        let excluded = self
            .local
            .config
            .read()
            .auto_memory_clean
            .excluded_processes
            .clone();
        let (res, log) = self.local.memory_mgr.clean_all_user_working_sets(
            &procs,
            &excluded,
            min_working_set_mb.saturating_mul(1024 * 1024),
            "user",
        );
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(res)
    }

    pub async fn list_rules(&self) -> Result<Vec<ProcessRule>> {
        if let Some(res) = self
            .try_ipc::<Vec<ProcessRule>>(IpcCommand::ListRules, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.rule_engine.list_rules())
    }

    pub async fn upsert_rule(&self, mut rule: ProcessRule) -> Result<ProcessRule> {
        validate_rule(&rule)?;
        if let Some(res) = self
            .try_ipc::<ProcessRule>(IpcCommand::UpsertRule, serde_json::to_value(&rule)?)
            .await
        {
            return res;
        }
        rule.updated_at = chrono::Utc::now().timestamp_millis();
        if rule.created_at == 0 {
            rule.created_at = rule.updated_at;
        }
        self.local.storage.upsert_rule(&rule)?;
        let all = self.local.storage.list_rules()?;
        let restore_logs = self.local.rule_engine.sync_rules(
            all,
            &self.local.platform,
            &self.local.process_mgr,
        );
        for l in restore_logs {
            let _ = self.local.storage.insert_operation_log(&l);
        }
        let mut log = OperationLogEntry::new("rule", "upsert_rule", "user");
        log.target_process = Some(rule.process_name.clone());
        log.after_value = Some(rule.rule_name.clone());
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(rule)
    }

    pub async fn delete_rule(&self, rule_id: String) -> Result<bool> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::DeleteRule, json!({ "rule_id": rule_id }))
            .await
        {
            let v = res?;
            return Ok(v["deleted"].as_bool().unwrap_or(false));
        }
        let deleted = self.local.storage.delete_rule(&rule_id)?;
        let all = self.local.storage.list_rules()?;
        let restore_logs = self.local.rule_engine.sync_rules(
            all,
            &self.local.platform,
            &self.local.process_mgr,
        );
        for l in restore_logs {
            let _ = self.local.storage.insert_operation_log(&l);
        }
        let mut log = OperationLogEntry::new("rule", "delete_rule", "user");
        log.before_value = Some(rule_id);
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(deleted)
    }

    pub async fn get_rule_conflicts(&self) -> Result<Vec<RuleConflict>> {
        if let Some(res) = self
            .try_ipc::<Vec<RuleConflict>>(IpcCommand::GetRuleConflicts, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.rule_engine.detect_conflicts())
    }

    pub async fn get_scheduler_snapshot(&self) -> Result<DynamicSchedulerSnapshot> {
        if let Some(res) = self
            .try_ipc::<DynamicSchedulerSnapshot>(IpcCommand::GetSchedulerSnapshot, Value::Null)
            .await
        {
            return res;
        }
        let cfg = self.local.config.read().dynamic_scheduler.clone();
        Ok(self.local.rule_engine.scheduler_snapshot(&cfg))
    }

    pub async fn list_watchdog_rules(&self) -> Result<Vec<WatchdogRule>> {
        if let Some(res) = self
            .try_ipc::<Vec<WatchdogRule>>(IpcCommand::ListWatchdogRules, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.watchdog.list_rules())
    }

    pub async fn upsert_watchdog_rule(&self, mut rule: WatchdogRule) -> Result<WatchdogRule> {
        validate_watchdog_rule(&rule)?;
        if let Some(res) = self
            .try_ipc::<WatchdogRule>(
                IpcCommand::UpsertWatchdogRule,
                serde_json::to_value(&rule)?,
            )
            .await
        {
            return res;
        }
        rule.updated_at = chrono::Utc::now().timestamp_millis();
        if rule.created_at == 0 {
            rule.created_at = rule.updated_at;
        }
        self.local.storage.upsert_watchdog_rule(&rule)?;
        self.local
            .watchdog
            .set_rules(self.local.storage.list_watchdog_rules()?);
        let mut log = OperationLogEntry::new("watchdog", "upsert_watchdog_rule", "user");
        log.target_process = Some(rule.process_name.clone());
        log.after_value = Some(rule.name.clone());
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(rule)
    }

    pub async fn delete_watchdog_rule(&self, id: String) -> Result<bool> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::DeleteWatchdogRule, json!({ "id": id }))
            .await
        {
            let v = res?;
            return Ok(v["deleted"].as_bool().unwrap_or(false));
        }
        let deleted = self.local.storage.delete_watchdog_rule(&id)?;
        self.local
            .watchdog
            .set_rules(self.local.storage.list_watchdog_rules()?);
        let mut log = OperationLogEntry::new("watchdog", "delete_watchdog_rule", "user");
        log.before_value = Some(id);
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(deleted)
    }

    pub async fn get_watchdog_alerts(&self) -> Result<Vec<WatchdogAlertEvent>> {
        if let Some(res) = self
            .try_ipc::<Vec<WatchdogAlertEvent>>(IpcCommand::GetWatchdogAlerts, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.watchdog.recent_alerts())
    }

    pub async fn list_performance_profiles(&self) -> Result<Vec<PerformanceProfile>> {
        if let Some(res) = self
            .try_ipc::<Vec<PerformanceProfile>>(IpcCommand::ListPerformanceProfiles, Value::Null)
            .await
        {
            return res;
        }
        Ok(self.local.mode_controller.list_profiles())
    }

    pub async fn upsert_performance_profile(
        &self,
        profile: PerformanceProfile,
    ) -> Result<PerformanceProfile> {
        if let Some(res) = self
            .try_ipc::<PerformanceProfile>(
                IpcCommand::UpsertPerformanceProfile,
                serde_json::to_value(&profile)?,
            )
            .await
        {
            return res;
        }
        self.local.storage.upsert_performance_profile(&profile)?;
        let all = self.local.storage.list_performance_profiles()?;
        self.local.mode_controller.set_profiles(all);
        Ok(profile)
    }

    pub async fn delete_performance_profile(&self, id: String) -> Result<bool> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::DeletePerformanceProfile, json!({ "id": id }))
            .await
        {
            let v = res?;
            return Ok(v["deleted"].as_bool().unwrap_or(false));
        }
        let deleted = self.local.storage.delete_performance_profile(&id)?;
        let all = self.local.storage.list_performance_profiles()?;
        self.local.mode_controller.set_profiles(all);
        Ok(deleted)
    }

    pub async fn activate_performance_mode(&self, id: String) -> Result<String> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::ActivatePerformanceMode, json!({ "id": id }))
            .await
        {
            let v = res?;
            return Ok(v["active_mode"].as_str().unwrap_or("normal").to_string());
        }
        let procs = self.local.process_mgr.list_processes();
        let (logs, saved) = self.local.mode_controller.activate_mode(
            &id,
            &procs,
            &self.local.platform,
            &self.local.platform,
            &self.local.process_mgr,
            "user",
        )?;
        for s in saved {
            let _ = self.local.storage.save_process_state(&s);
        }
        for l in logs {
            let _ = self.local.storage.insert_operation_log(&l);
        }
        {
            let mut cfg = self.local.config.write();
            cfg.active_performance_mode = id.clone();
            let _ = self.local.storage.save_app_config(&cfg);
            let _ = cfg.save_to_file(&self.local.paths.config_file);
        }
        Ok(id)
    }

    pub async fn list_power_plans(&self) -> Result<Vec<PowerPlanInfo>> {
        if let Some(res) = self
            .try_ipc::<Vec<PowerPlanInfo>>(IpcCommand::ListPowerPlans, Value::Null)
            .await
        {
            return res;
        }
        self.local.platform.list_power_plans()
    }

    pub async fn set_active_power_plan(&self, guid: String) -> Result<String> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::SetActivePowerPlan, json!({ "guid": guid }))
            .await
        {
            let v = res?;
            return Ok(v["active_guid"].as_str().unwrap_or(&guid).to_string());
        }
        let active = self.local.platform.set_active_power_plan(&guid)?;
        let mut log = OperationLogEntry::new("performance_mode", "set_power_plan", "user");
        log.after_value = Some(active.clone());
        let _ = self.local.storage.insert_operation_log(&log);
        Ok(active)
    }

    pub async fn get_operation_logs(
        &self,
        category: Option<String>,
        since_ms: Option<i64>,
        search: Option<String>,
        limit: usize,
    ) -> Result<Vec<OperationLogEntry>> {
        if let Some(res) = self
            .try_ipc::<Vec<OperationLogEntry>>(
                IpcCommand::GetOperationLogs,
                json!({
                    "category": category,
                    "since_ms": since_ms,
                    "search": search,
                    "limit": limit
                }),
            )
            .await
        {
            return res;
        }
        let _ = self.local.batch_buffer.flush(&self.local.storage);
        self.local.storage.query_operation_logs(
            category.as_deref(),
            since_ms,
            search.as_deref(),
            limit,
        )
    }

    pub async fn export_logs_csv(
        &self,
        category: Option<String>,
        since_ms: Option<i64>,
        search: Option<String>,
        limit: usize,
    ) -> Result<String> {
        if let Some(res) = self
            .try_ipc::<Value>(
                IpcCommand::ExportLogsCsv,
                json!({
                    "category": category,
                    "since_ms": since_ms,
                    "search": search,
                    "limit": limit
                }),
            )
            .await
        {
            let v = res?;
            return Ok(v["csv"].as_str().unwrap_or("").to_string());
        }
        let _ = self.local.batch_buffer.flush(&self.local.storage);
        self.local.storage.export_logs_csv(
            category.as_deref(),
            since_ms,
            search.as_deref(),
            limit,
        )
    }

    pub async fn get_app_config(&self) -> Result<AppConfig> {
        if let Some(res) = self
            .try_ipc::<AppConfig>(IpcCommand::GetAppConfig, Value::Null)
            .await
        {
            if let Ok(mut cfg) = res {
                // Preserve per-user desktop UI preferences (theme, language, table layout, updates)
                // when running GUI as a non-elevated user against the elevated background service.
                if !self.local.platform.is_current_process_elevated()
                    && let Ok(local_disk) = AppConfig::load_from_file(&self.local.paths.config_file) {
                        cfg.language = local_disk.language;
                        cfg.theme = local_disk.theme;
                        cfg.minimize_to_tray = local_disk.minimize_to_tray;
                        cfg.start_with_windows = local_disk.start_with_windows;
                        cfg.process_table = local_disk.process_table;
                        cfg.updates = local_disk.updates;
                    }
                *self.local.config.write() = cfg.clone();
                return Ok(cfg);
            }
            return res;
        }
        Ok(self.local.config.read().clone())
    }

    pub async fn update_app_config(&self, mut next: AppConfig) -> Result<AppConfig> {
        next.normalize();
        // Sync HKCU autostart in interactive user session.
        if let Err(e) = crate::autostart::set_user_autostart(next.start_with_windows) {
            tracing::warn!(error = %e, "Failed updating HKCU autostart entry");
        }

        let current = self.local.config.read().clone();
        let service_fields_changed = service_config_differs(&current, &next);

        if self.is_service_connected() {
            if !self.local.platform.is_current_process_elevated() && !service_fields_changed {
                // Only GUI-local preferences changed (theme, language, table columns, update settings):
                // persist locally for this interactive user without requiring Admin elevation.
                self.local.storage.save_app_config(&next)?;
                next.save_to_file(&self.local.paths.config_file)?;
                *self.local.config.write() = next.clone();
                return Ok(next);
            }

            if let Some(res) = self
                .try_ipc::<AppConfig>(IpcCommand::UpdateAppConfig, serde_json::to_value(&next)?)
                .await
            {
                if let Ok(saved) = &res {
                    let _ = self.local.storage.save_app_config(saved);
                    let _ = saved.save_to_file(&self.local.paths.config_file);
                    *self.local.config.write() = saved.clone();
                }
                return res;
            }
        }

        self.local.storage.save_app_config(&next)?;
        next.save_to_file(&self.local.paths.config_file)?;
        *self.local.config.write() = next.clone();
        Ok(next)
    }

    pub async fn purge_old_data(&self) -> Result<usize> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::PurgeOldData, Value::Null)
            .await
        {
            let v = res?;
            return Ok(v["deleted_rows"].as_u64().unwrap_or(0) as usize);
        }
        let days = self.local.config.read().history_retention_days;
        self.local.storage.purge_old_data(days)
    }

    pub async fn export_data_json(&self) -> Result<String> {
        if let Some(res) = self
            .try_ipc::<Value>(IpcCommand::ExportDataJson, Value::Null)
            .await
        {
            let v = res?;
            return Ok(v["json"].as_str().unwrap_or("{}").to_string());
        }
        let _ = self.local.batch_buffer.flush(&self.local.storage);
        let cfg = self.local.config.read().clone();
        self.local.storage.export_json(&cfg)
    }

    /// Gracefully flushes local storage and optionally stops the Windows Service on GUI exit.
    pub fn on_app_exit(&self) {
        let _ = self.local.batch_buffer.flush(&self.local.storage);
        let stop_service = self.local.config.read().stop_service_on_exit;
        if stop_service {
            let _ = try_stop_windows_service();
        }
    }
}

fn service_config_differs(a: &AppConfig, b: &AppConfig) -> bool {
    a.stop_service_on_exit != b.stop_service_on_exit
        || a.process_refresh_interval_ms != b.process_refresh_interval_ms
        || a.system_refresh_interval_ms != b.system_refresh_interval_ms
        || a.history_retention_days != b.history_retention_days
        || a.log_level != b.log_level
        || a.rules_auto_apply != b.rules_auto_apply
        || a.active_performance_mode != b.active_performance_mode
        || a.dynamic_scheduler != b.dynamic_scheduler
        || a.auto_memory_clean != b.auto_memory_clean
}

fn query_scm_brief() -> (bool, bool) {
    let Ok(mgr) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else {
        return (false, false);
    };
    let Ok(srv) = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) else {
        return (false, false);
    };
    let running = srv
        .query_status()
        .map(|s| s.current_state == ServiceState::Running)
        .unwrap_or(false);
    (true, running)
}

fn try_stop_windows_service() -> Result<()> {
    let mgr = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| OptimizerError::ServiceError(e.to_string()))?;
    let srv = mgr
        .open_service(SERVICE_NAME, ServiceAccess::STOP)
        .map_err(|e| OptimizerError::ServiceError(e.to_string()))?;
    srv.stop()
        .map_err(|e| OptimizerError::ServiceError(e.to_string()))?;
    Ok(())
}
