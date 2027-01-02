//! Modular headless background service runtime hosting:
//! - Periodic process monitoring, rules, dynamic CPU scheduler, Watchdog, and performance modes
//! - Separate system monitor + monotonic-clock automatic memory cleaner
//! - Batched SQLite telemetry/log writer + retention pruner
//! - Strictly authorized Windows Named Pipe IPC server

pub mod authorization;
mod dispatcher;
pub mod foreground;
mod loops;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use optimizer_common::{AppConfig, AppPaths, MonotonicClock, Result};
use optimizer_core::{
    ModeRollbackSnapshot, OperationLogEntry, ProcessPlatform, RulePowerOverrideSnapshot,
    SystemPlatform,
};
use optimizer_ipc::{
    ClientIdentity, IpcHandler, IpcRequest, IpcResponse, IpcServer, DEFAULT_PIPE_NAME,
};
use optimizer_memory::MemoryManager;
use optimizer_monitor::{MonitorAutomationFlags, SystemMonitor};
use optimizer_process::ProcessManager;
use optimizer_rules::{PerformanceModeController, RuleEngine, WatchdogExecutor};
use optimizer_storage::{HistoryBatchBuffer, StorageRepository};
use optimizer_windows::WindowsPlatform;
use parking_lot::{Mutex, RwLock};
use tokio::sync::watch;

use self::authorization::AuthPolicy;
use self::foreground::ForegroundTracker;

/// Core headless engine shared between background monitoring loops and authorized IPC handlers.
pub struct ServiceRuntime {
    pub(crate) paths: AppPaths,
    pub(crate) pipe_name: String,
    pub(crate) started_at: Instant,
    pub(crate) clock: MonotonicClock,
    pub(crate) auth_policy: AuthPolicy,
    pub(crate) platform: Arc<WindowsPlatform>,
    pub(crate) process_mgr: Arc<ProcessManager<WindowsPlatform>>,
    pub(crate) memory_mgr: Arc<MemoryManager<WindowsPlatform>>,
    pub(crate) system_monitor: Arc<SystemMonitor<WindowsPlatform, WindowsPlatform>>,
    pub(crate) rule_engine: Arc<RuleEngine>,
    pub(crate) watchdog: Arc<WatchdogExecutor>,
    pub(crate) mode_controller: Arc<PerformanceModeController>,
    pub(crate) storage: Arc<StorageRepository>,
    pub(crate) batch_buffer: Arc<HistoryBatchBuffer>,
    pub(crate) config: RwLock<AppConfig>,
    pub(crate) foreground: ForegroundTracker,
    pub(crate) metric_healthy_flag: AtomicBool,
    pub(crate) persisted_mode_rollback: Mutex<Option<ModeRollbackSnapshot>>,
    pub(crate) persisted_rule_power: Mutex<Option<RulePowerOverrideSnapshot>>,
    /// Rate-limits duplicate `authorization_denied` audit rows per `(client_pid, command)` so a
    /// misconfigured/stale client polling every 2s cannot flood SQLite `operation_logs`.
    pub(crate) denied_audit_cooldown: Mutex<HashMap<(u32, String), Instant>>,
}

impl ServiceRuntime {
    /// Initializes storage, config, platform telemetry, rules, saved rollback states, and profiles
    /// using the strict production authorization policy.
    pub fn initialize(paths: AppPaths, pipe_name: Option<String>) -> Result<Arc<Self>> {
        Self::initialize_with_policy(paths, pipe_name, AuthPolicy::production())
    }

    /// Initializes the service runtime with an explicit [`AuthPolicy`] (used by tests).
    pub fn initialize_with_policy(
        paths: AppPaths,
        pipe_name: Option<String>,
        auth_policy: AuthPolicy,
    ) -> Result<Arc<Self>> {
        paths.ensure_dirs()?;

        let storage = Arc::new(StorageRepository::open(&paths.database_file)?);

        // Load config from SQLite or JSON file, normalizing and syncing both.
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
        let loaded_rule_power = storage.load_rule_power_override().ok().flatten();
        if let Some(ref ov) = loaded_rule_power {
            rule_engine.restore_persisted_power_override(ov.clone());
        }

        let watchdog = Arc::new(WatchdogExecutor::new());
        watchdog.set_rules(storage.list_watchdog_rules()?);

        let profiles = storage.list_performance_profiles()?;
        let mode_controller = Arc::new(PerformanceModeController::new(
            profiles,
            config.active_performance_mode.clone(),
        ));
        let loaded_mode_rollback = storage.load_mode_rollback_state().ok().flatten();
        if let Some(ref snap) = loaded_mode_rollback {
            mode_controller.restore_persisted_rollback(snap.clone());
        }

        // Clean up expired daily log files on startup as well.
        let _ = optimizer_common::cleanup_old_log_files(
            &paths.log_dir,
            config.history_retention_days,
        );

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
        let initial_healthy = system_monitor.collect_snapshot(&procs, &flags).is_ok();

        let runtime = Arc::new(Self {
            paths,
            pipe_name: pipe_name.unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string()),
            started_at: Instant::now(),
            clock: MonotonicClock::new(),
            auth_policy,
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
            foreground: ForegroundTracker::new(),
            metric_healthy_flag: AtomicBool::new(initial_healthy),
            persisted_mode_rollback: Mutex::new(loaded_mode_rollback),
            persisted_rule_power: Mutex::new(loaded_rule_power),
            denied_audit_cooldown: Mutex::new(HashMap::new()),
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

    /// Persists active mode/rule power-plan rollback snapshots to SQLite ONLY when changed,
    /// ensuring crash/restart recovery without unnecessary disk writes on idle ticks.
    pub(crate) fn sync_rollback_snapshots(&self) {
        let next_mode = self.mode_controller.rollback_snapshot();
        {
            let mut prev = self.persisted_mode_rollback.lock();
            if *prev != next_mode {
                if let Err(e) = self.storage.save_mode_rollback_state(next_mode.as_ref()) {
                    tracing::warn!(error = %e, "Failed persisting performance mode rollback state");
                } else {
                    *prev = next_mode;
                }
            }
        }

        let next_rule_power = self.rule_engine.power_override_snapshot();
        {
            let mut prev = self.persisted_rule_power.lock();
            if *prev != next_rule_power {
                if let Err(e) = self
                    .storage
                    .save_rule_power_override(next_rule_power.as_ref())
                {
                    tracing::warn!(error = %e, "Failed persisting rule power-plan rollback state");
                } else {
                    *prev = next_rule_power;
                }
            }
        }
    }

    /// Handles Windows SCM `SessionChange` notifications (Lock / Logoff / Disconnect / Switch).
    /// Clears stale foreground PID tracking for locked or logged-off sessions so background
    /// dynamic scheduling does not mistakenly treat a locked desktop window as active foreground.
    pub fn on_session_change(
        &self,
        session_id: u32,
        clears_foreground: bool,
        reason_label: &str,
    ) {
        if clears_foreground && self.foreground.clear_for_session(session_id) {
            tracing::info!(
                session_id,
                reason = reason_label,
                "Cleared cached foreground PID due to Windows session state change"
            );
            let mut log = OperationLogEntry::new("service", "session_foreground_cleared", "service");
            log.after_value = Some(format!("session={session_id}, reason={reason_label}"));
            self.batch_buffer.push_log(log);
        }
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
                        let should_flush = flush_ticks.is_multiple_of(10);
                        let should_purge = flush_ticks.is_multiple_of(3600);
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
