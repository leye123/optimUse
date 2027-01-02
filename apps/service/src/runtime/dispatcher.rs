//! Authorized IPC command dispatcher for `ServiceRuntime`.
//!
//! Every request passes through `authorization::authorize_command()` BEFORE reaching any handler,
//! and denied calls are recorded both in structured tracing logs and in SQLite `operation_logs`.

use optimizer_common::{utc_now_ms, AppConfig, OptimizerError, Result};
use optimizer_core::{
    rules::validate_rule, validate_watchdog_rule, BundleImportSummary, MetricStatus,
    OperationLogEntry, OperationStatus, PerformanceProfile, PowerPlatform, PriorityClass,
    ProcessPlatform, ProcessRule, RulesProfilesBundle, ServiceStatusInfo, WatchdogRule,
};
use optimizer_ipc::{ClientIdentity, IpcCommand, IpcRequest};
use optimizer_monitor::MonitorAutomationFlags;
use serde::Deserialize;
use serde_json::{json, Value};

use super::authorization::{
    authorize_command, extract_target_pid, filter_processes_for_permission,
    is_operation_log_visible_to_client, redact_process_for_client, PermissionLevel,
};
use super::ServiceRuntime;

impl ServiceRuntime {
    pub(crate) fn dispatch_command(
        &self,
        client: &ClientIdentity,
        req: &IpcRequest,
    ) -> Result<Value> {
        let actor = client
            .username
            .as_deref()
            .map(|u| format!("ipc:{u}(pid:{})", client.pid))
            .unwrap_or_else(|| format!("ipc:pid:{}", client.pid));

        // Resolve target process (if any) BEFORE authorization so standard-user ownership/elevation
        // checks are evaluated strictly against real OS metadata.
        let target_proc = extract_target_pid(req).and_then(|pid| self.process_mgr.find_by_pid(pid));

        let permission = match authorize_command(
            client,
            req,
            target_proc.as_ref(),
            &self.auth_policy,
        ) {
            Ok(level) => level,
            Err(err) => {
                // Always deny unauthorized requests, but coalesce duplicate audit log rows for
                // the same `(client_pid, command)` within 60s so polling commands like
                // `ReportForegroundPid` cannot flood SQLite `operation_logs`.
                let cmd_name = format!("{:?}", req.command);
                let should_audit = {
                    let now = std::time::Instant::now();
                    let mut map = self.denied_audit_cooldown.lock();
                    if map.len() > 256 {
                        map.retain(|_, ts| now.saturating_duration_since(*ts).as_secs() < 60);
                    }
                    let key = (client.pid, cmd_name.clone());
                    match map.get(&key) {
                        Some(last) if now.saturating_duration_since(*last).as_secs() < 60 => false,
                        _ => {
                            map.insert(key, now);
                            true
                        }
                    }
                };

                if should_audit {
                    tracing::warn!(
                        command = ?req.command,
                        client_pid = client.pid,
                        client_session = client.session_id,
                        client_user = ?client.username,
                        client_sid = ?client.user_sid,
                        client_exe = ?client.exe_path,
                        elevated = client.is_elevated,
                        error = %err,
                        "Denied unauthorized IPC request"
                    );
                    let mut log = OperationLogEntry::new("ipc", "authorization_denied", &actor);
                    log.target_pid = target_proc
                        .as_ref()
                        .map(|p| p.pid)
                        .or_else(|| extract_target_pid(req));
                    log.target_process = target_proc.as_ref().map(|p| p.name.clone());
                    log.before_value = Some(cmd_name);
                    log.after_value = client.exe_path.clone();
                    log.success = false;
                    log.status = Some(OperationStatus::AccessDenied);
                    log.error_message = Some(err.to_string());
                    let _ = self.storage.insert_operation_log(&log);
                } else {
                    tracing::debug!(
                        command = ?req.command,
                        client_pid = client.pid,
                        error = %err,
                        "Denied repeated unauthorized IPC request (audit coalesced)"
                    );
                }
                return Err(err);
            }
        };

        if req.command.is_mutating() {
            tracing::info!(
                command = ?req.command,
                permission = ?permission,
                client_pid = client.pid,
                client_user = ?client.username,
                elevated = client.is_elevated,
                "Authorized IPC mutation request"
            );
        }

        match req.command {
            IpcCommand::Ping
            | IpcCommand::GetServiceStatus
            | IpcCommand::GetSystemStaticInfo
            | IpcCommand::GetSystemSnapshot
            | IpcCommand::GetSystemHistory
            | IpcCommand::ReportForegroundPid => self.handle_system_cmd(client, req),

            IpcCommand::GetProcessList
            | IpcCommand::GetProcessDetail
            | IpcCommand::SetProcessPriority
            | IpcCommand::SetProcessCpuSets
            | IpcCommand::SetProcessEfficiencyMode
            | IpcCommand::RestoreProcessOriginal
            | IpcCommand::TerminateProcess
            | IpcCommand::SuspendProcess
            | IpcCommand::ResumeProcess => self.handle_process_cmd(client, req, &actor),

            IpcCommand::GetMemoryInfo
            | IpcCommand::GetMemoryHistory
            | IpcCommand::GetMemoryCleanHistory
            | IpcCommand::GetMemoryCleanEffectiveness
            | IpcCommand::GetAdvancedMemoryCapabilities
            | IpcCommand::CleanProcessWorkingSet
            | IpcCommand::CleanAllUserWorkingSets => {
                self.handle_memory_cmd(client, permission, req, &actor)
            }

            IpcCommand::ListRules
            | IpcCommand::UpsertRule
            | IpcCommand::DeleteRule
            | IpcCommand::GetRuleConflicts
            | IpcCommand::GetSchedulerSnapshot
            | IpcCommand::ListWatchdogRules
            | IpcCommand::UpsertWatchdogRule
            | IpcCommand::DeleteWatchdogRule
            | IpcCommand::GetWatchdogAlerts
            | IpcCommand::ListPerformanceProfiles
            | IpcCommand::UpsertPerformanceProfile
            | IpcCommand::DeletePerformanceProfile
            | IpcCommand::ActivatePerformanceMode
            | IpcCommand::ExportRulesBundle
            | IpcCommand::ImportRulesBundle
            | IpcCommand::ListPowerPlans
            | IpcCommand::SetActivePowerPlan => self.handle_rules_and_modes_cmd(req, &actor),

            IpcCommand::GetOperationLogs
            | IpcCommand::ClearOperationLogs
            | IpcCommand::ExportLogsCsv
            | IpcCommand::GetAppConfig
            | IpcCommand::UpdateAppConfig
            | IpcCommand::PurgeOldData
            | IpcCommand::ExportDataJson => self.handle_logs_and_config_cmd(client, req, &actor),
        }
    }

    fn handle_system_cmd(&self, client: &ClientIdentity, req: &IpcRequest) -> Result<Value> {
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
                let cpu_status = self.system_monitor.cpu_metric_status(self.metric_max_stale());
                let monitor_detail = match &cpu_status {
                    MetricStatus::Valid(_) => None,
                    MetricStatus::Unavailable => Some("System CPU metric unavailable".to_string()),
                    MetricStatus::Stale => Some("System CPU metric is stale".to_string()),
                    MetricStatus::Error(e) => Some(e.clone()),
                };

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
                    foreground_pid_synced: self.foreground.effective_pid().is_some(),
                    monitor_healthy: cpu_status.is_valid(),
                    monitor_status_detail: monitor_detail,
                };
                Ok(serde_json::to_value(status)?)
            }

            IpcCommand::GetSystemStaticInfo => {
                Ok(serde_json::to_value(self.system_monitor.static_info())?)
            }

            IpcCommand::GetSystemSnapshot => {
                let cpu_status = self.system_monitor.cpu_metric_status(self.metric_max_stale());
                let mut snap = match self.system_monitor.last_snapshot() {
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
                snap.cpu_metric_healthy = cpu_status.is_valid();
                snap.cpu_metric_status = Some(cpu_status);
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

            IpcCommand::ReportForegroundPid => {
                #[derive(Deserialize)]
                struct Args {
                    pid: Option<u32>,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let updated = self.foreground.record_report(client, args.pid)?;
                Ok(json!({
                    "accepted": true,
                    "updated": updated,
                    "session_id": client.session_id
                }))
            }

            _ => unreachable!("Routed exclusively to handle_system_cmd"),
        }
    }

    fn handle_process_cmd(
        &self,
        client: &ClientIdentity,
        req: &IpcRequest,
        actor: &str,
    ) -> Result<Value> {
        match req.command {
            IpcCommand::GetProcessList => {
                let mut procs = self.process_mgr.list_processes();
                if !client.is_elevated {
                    for p in &mut procs {
                        redact_process_for_client(client, p);
                    }
                }
                Ok(serde_json::to_value(procs)?)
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
                let mut detail = self.process_mgr.get_process_detail(args.pid, matching_ids)?;
                redact_process_for_client(client, &mut detail.info);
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
                    actor,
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
                        .set_cpu_sets(args.pid, &args.cpu_set_ids, "manual", actor)?;
                if let Some(s) = saved {
                    let _ = self.storage.save_process_state(&s);
                }
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(verified)?)
            }

            IpcCommand::SetProcessEfficiencyMode => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                    enabled: bool,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let (verified, log, saved) = self
                    .process_mgr
                    .set_efficiency_mode(args.pid, args.enabled, "manual", actor)?;
                if let Some(s) = saved {
                    let _ = self.storage.save_process_state(&s);
                }
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "efficiency_mode": verified }))
            }

            IpcCommand::RestoreProcessOriginal => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let proc_id = self.process_mgr.find_by_pid(args.pid).map(|p| p.identity);
                let log = self.process_mgr.restore_original(args.pid, actor)?;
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
                let log = self.process_mgr.terminate_process(args.pid, actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::SuspendProcess => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let log = self.process_mgr.suspend_process(args.pid, actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            IpcCommand::ResumeProcess => {
                #[derive(Deserialize)]
                struct Args {
                    pid: u32,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                let log = self.process_mgr.resume_process(args.pid, actor)?;
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(log)?)
            }

            _ => unreachable!("Routed exclusively to handle_process_cmd"),
        }
    }

    fn handle_memory_cmd(
        &self,
        client: &ClientIdentity,
        permission: PermissionLevel,
        req: &IpcRequest,
        actor: &str,
    ) -> Result<Value> {
        match req.command {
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

            IpcCommand::GetMemoryCleanEffectiveness => {
                Ok(serde_json::to_value(self.memory_mgr.effectiveness_history())?)
            }

            IpcCommand::GetAdvancedMemoryCapabilities => {
                Ok(serde_json::to_value(self.memory_mgr.advanced_capabilities())?)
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
                    actor,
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
                let all_procs = self.process_mgr.list_processes();
                let scoped_procs = filter_processes_for_permission(client, permission, &all_procs);
                let excluded = self.config.read().auto_memory_clean.excluded_processes.clone();
                let (res, log) = self.memory_mgr.clean_all_user_working_sets(
                    &scoped_procs,
                    &excluded,
                    args.min_working_set_mb.saturating_mul(1024 * 1024),
                    actor,
                );
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(res)?)
            }

            _ => unreachable!("Routed exclusively to handle_memory_cmd"),
        }
    }

    fn handle_rules_and_modes_cmd(&self, req: &IpcRequest, actor: &str) -> Result<Value> {
        match req.command {
            IpcCommand::ListRules => Ok(serde_json::to_value(self.rule_engine.list_rules())?),

            IpcCommand::UpsertRule => {
                let mut rule: ProcessRule = serde_json::from_value(req.payload.clone())?;
                validate_rule(&rule)?;
                rule.updated_at = utc_now_ms();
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
                let mut log = OperationLogEntry::new("rule", "upsert_rule", actor);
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
                let mut log = OperationLogEntry::new("rule", "delete_rule", actor);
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
                rule.updated_at = utc_now_ms();
                if rule.created_at == 0 {
                    rule.created_at = rule.updated_at;
                }
                self.storage.upsert_watchdog_rule(&rule)?;
                self.watchdog.set_rules(self.storage.list_watchdog_rules()?);
                let mut log = OperationLogEntry::new("watchdog", "upsert_watchdog_rule", actor);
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
                let mut log = OperationLogEntry::new("watchdog", "delete_watchdog_rule", actor);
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
                    actor,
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
                self.sync_rollback_snapshots();
                Ok(json!({ "active_mode": args.id }))
            }

            IpcCommand::ExportRulesBundle => {
                let bundle = RulesProfilesBundle {
                    version: 1,
                    exported_at_ms: utc_now_ms(),
                    rules: self.storage.list_rules()?,
                    watchdog_rules: self.storage.list_watchdog_rules()?,
                    performance_profiles: self.storage.list_performance_profiles()?,
                };
                let json_str = serde_json::to_string_pretty(&bundle)?;
                Ok(json!({ "json": json_str }))
            }

            IpcCommand::ImportRulesBundle => {
                #[derive(Deserialize)]
                struct Args {
                    json: String,
                }
                let args: Args = serde_json::from_value(req.payload.clone())?;
                if args.json.len() > 2 * 1024 * 1024 {
                    return Err(OptimizerError::InvalidArgument(
                        "Rules bundle JSON exceeds 2 MiB safety limit".to_string(),
                    ));
                }
                let bundle: RulesProfilesBundle = serde_json::from_str(&args.json)?;
                let mut summary = BundleImportSummary::default();
                let now = utc_now_ms();

                for mut rule in bundle.rules {
                    if let Err(err) = validate_rule(&rule) {
                        summary.skipped_count += 1;
                        summary
                            .warnings
                            .push(format!("Skipped rule '{}': {err}", rule.rule_name));
                        continue;
                    }
                    if rule.rule_id.trim().is_empty() {
                        rule.rule_id = uuid::Uuid::new_v4().to_string();
                    }
                    if rule.created_at == 0 {
                        rule.created_at = now;
                    }
                    rule.updated_at = now;
                    self.storage.upsert_rule(&rule)?;
                    summary.imported_rules += 1;
                }

                for mut wd in bundle.watchdog_rules {
                    if let Err(err) = validate_watchdog_rule(&wd) {
                        summary.skipped_count += 1;
                        summary
                            .warnings
                            .push(format!("Skipped watchdog '{}': {err}", wd.name));
                        continue;
                    }
                    if wd.id.trim().is_empty() {
                        wd.id = uuid::Uuid::new_v4().to_string();
                    }
                    if wd.created_at == 0 {
                        wd.created_at = now;
                    }
                    wd.updated_at = now;
                    self.storage.upsert_watchdog_rule(&wd)?;
                    summary.imported_watchdogs += 1;
                }

                for profile in bundle.performance_profiles {
                    if profile.id.trim().is_empty()
                        || profile.name.trim().is_empty()
                        || profile
                            .target_priority
                            .is_some_and(PriorityClass::is_dangerous)
                    {
                        summary.skipped_count += 1;
                        summary.warnings.push(format!(
                            "Skipped invalid or dangerous profile '{}'",
                            profile.name
                        ));
                        continue;
                    }
                    self.storage.upsert_performance_profile(&profile)?;
                    summary.imported_profiles += 1;
                }

                let all_rules = self.storage.list_rules()?;
                let restore_logs =
                    self.rule_engine
                        .sync_rules(all_rules, &self.platform, &self.process_mgr);
                for l in restore_logs {
                    let _ = self.storage.insert_operation_log(&l);
                }
                self.watchdog.set_rules(self.storage.list_watchdog_rules()?);
                self.mode_controller
                    .set_profiles(self.storage.list_performance_profiles()?);

                let mut log = OperationLogEntry::new("rule", "import_rules_bundle", actor);
                log.after_value = Some(format!(
                    "rules={}, watchdogs={}, profiles={}, skipped={}",
                    summary.imported_rules,
                    summary.imported_watchdogs,
                    summary.imported_profiles,
                    summary.skipped_count
                ));
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(summary)?)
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
                let mut log = OperationLogEntry::new("performance_mode", "set_power_plan", actor);
                log.after_value = Some(active.clone());
                let _ = self.storage.insert_operation_log(&log);
                Ok(json!({ "active_guid": active }))
            }

            _ => unreachable!("Routed exclusively to handle_rules_and_modes_cmd"),
        }
    }

    fn handle_logs_and_config_cmd(
        &self,
        client: &ClientIdentity,
        req: &IpcRequest,
        actor: &str,
    ) -> Result<Value> {
        match req.command {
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
                let _ = self.batch_buffer.flush(&self.storage);
                let mut logs = self.storage.query_operation_logs(
                    args.category.as_deref(),
                    args.since_ms,
                    args.search.as_deref(),
                    args.limit,
                )?;
                if !client.is_elevated {
                    logs.retain(|l| is_operation_log_visible_to_client(client, l));
                }
                Ok(serde_json::to_value(logs)?)
            }

            IpcCommand::ClearOperationLogs => {
                #[derive(Deserialize, Default)]
                struct Args {
                    category: Option<String>,
                }
                let args: Args = serde_json::from_value(req.payload.clone()).unwrap_or_default();
                let _ = self.batch_buffer.flush(&self.storage);
                let deleted = self.storage.clear_operation_logs(args.category.as_deref())?;
                tracing::info!(
                    actor = actor,
                    category = ?args.category,
                    deleted_rows = deleted,
                    "Administrator manually cleared operation logs"
                );
                Ok(json!({ "deleted_rows": deleted }))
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
                let csv = if client.is_elevated {
                    self.storage.export_logs_csv(
                        args.category.as_deref(),
                        args.since_ms,
                        args.search.as_deref(),
                        args.limit,
                    )?
                } else {
                    let mut logs = self.storage.query_operation_logs(
                        args.category.as_deref(),
                        args.since_ms,
                        args.search.as_deref(),
                        args.limit,
                    )?;
                    logs.retain(|l| is_operation_log_visible_to_client(client, l));
                    optimizer_storage::format_logs_csv(&logs)
                };
                Ok(json!({ "csv": csv }))
            }

            IpcCommand::GetAppConfig => Ok(serde_json::to_value(self.config.read().clone())?),

            IpcCommand::UpdateAppConfig => {
                let mut next: AppConfig = serde_json::from_value(req.payload.clone())?;
                next.normalize();
                self.storage.save_app_config(&next)?;
                next.save_to_file(&self.paths.config_file)?;
                let _ = optimizer_common::update_log_level(&next.log_level);
                *self.config.write() = next.clone();
                let log = OperationLogEntry::new("service", "update_config", actor);
                let _ = self.storage.insert_operation_log(&log);
                Ok(serde_json::to_value(next)?)
            }

            IpcCommand::PurgeOldData => {
                let days = self.config.read().history_retention_days;
                let purged = self.storage.purge_old_data(days)?;
                let pruned_files =
                    optimizer_common::cleanup_old_log_files(&self.paths.log_dir, days);
                Ok(json!({ "deleted_rows": purged, "deleted_log_files": pruned_files }))
            }

            IpcCommand::ExportDataJson => {
                let _ = self.batch_buffer.flush(&self.storage);
                let cfg = self.config.read().clone();
                let exported = self.storage.export_json(&cfg)?;
                Ok(json!({ "json": exported }))
            }

            _ => unreachable!("Routed exclusively to handle_logs_and_config_cmd"),
        }
    }
}
