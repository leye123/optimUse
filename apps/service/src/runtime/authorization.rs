//! Per-command IPC authorization policy enforcing strict privilege separation between
//! `LocalSystem` Windows Service and interactive Named Pipe clients.
//!
//! Security model:
//! - Read-only telemetry queries are permitted for any local interactive user allowed by the pipe DACL.
//! - Non-elevated users may control ONLY processes owned by the exact same Windows SID, running in
//!   the exact same interactive session, and confirmed non-elevated (`is_elevated == Some(false)`).
//! - Global configuration, rules, Watchdogs, performance profiles/modes, Windows power plans,
//!   database purges, `RealTime` priority, and any elevated/cross-user/Session-0 process actions
//!   strictly require an elevated Administrator IPC client (`client.is_elevated == true`).

use std::path::PathBuf;

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{OperationLogEntry, PriorityClass, ProcessInfo};
use optimizer_ipc::{is_trusted_desktop_client, ClientIdentity, IpcCommand, IpcRequest};

/// Fine-grained authorization tier granted to an IPC request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionLevel {
    ReadOnly,
    ForegroundReport,
    UserProcessControl,
    ElevatedProcessControl,
    SystemAdministration,
}

/// Runtime policy controlling client binary checks (strict in production, configurable in tests).
#[derive(Debug, Clone)]
pub struct AuthPolicy {
    pub service_exe_dir: Option<PathBuf>,
    pub enforce_trusted_foreground_exe: bool,
}

impl AuthPolicy {
    /// Strict production policy anchored to the directory containing `SystemOptimizerService.exe`.
    pub fn production() -> Self {
        let service_exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        Self {
            service_exe_dir,
            enforce_trusted_foreground_exe: true,
        }
    }

    #[cfg(test)]
    pub fn for_test(enforce_trusted_foreground_exe: bool) -> Self {
        Self {
            service_exe_dir: None,
            enforce_trusted_foreground_exe,
        }
    }
}

/// Extracts target PID from per-process mutation payloads for pre-dispatch authorization lookup.
pub fn extract_target_pid(req: &IpcRequest) -> Option<u32> {
    match req.command {
        IpcCommand::SetProcessPriority
        | IpcCommand::SetProcessCpuSets
        | IpcCommand::SetProcessEfficiencyMode
        | IpcCommand::RestoreProcessOriginal
        | IpcCommand::TerminateProcess
        | IpcCommand::SuspendProcess
        | IpcCommand::ResumeProcess
        | IpcCommand::CleanProcessWorkingSet => {
            req.payload.get("pid").and_then(|v| v.as_u64()).and_then(|p| u32::try_from(p).ok())
        }
        _ => None,
    }
}

/// Authorizes an incoming IPC command against the verified Windows client identity and target process.
pub fn authorize_command(
    client: &ClientIdentity,
    req: &IpcRequest,
    target_process: Option<&ProcessInfo>,
    policy: &AuthPolicy,
) -> Result<PermissionLevel> {
    match req.command {
        // 1. Read-only monitoring & inspection queries
        IpcCommand::Ping
        | IpcCommand::GetServiceStatus
        | IpcCommand::GetSystemStaticInfo
        | IpcCommand::GetSystemSnapshot
        | IpcCommand::GetSystemHistory
        | IpcCommand::GetMemoryInfo
        | IpcCommand::GetMemoryHistory
        | IpcCommand::GetMemoryCleanHistory
        | IpcCommand::GetMemoryCleanEffectiveness
        | IpcCommand::GetAdvancedMemoryCapabilities
        | IpcCommand::GetProcessList
        | IpcCommand::GetProcessDetail
        | IpcCommand::ListRules
        | IpcCommand::GetRuleConflicts
        | IpcCommand::GetSchedulerSnapshot
        | IpcCommand::ListWatchdogRules
        | IpcCommand::GetWatchdogAlerts
        | IpcCommand::ListPerformanceProfiles
        | IpcCommand::ExportRulesBundle
        | IpcCommand::ListPowerPlans
        | IpcCommand::GetOperationLogs
        | IpcCommand::ExportLogsCsv
        | IpcCommand::GetAppConfig => Ok(PermissionLevel::ReadOnly),

        // 2. Interactive session foreground window focus report (Session 0 protection)
        IpcCommand::ReportForegroundPid => {
            if client.session_id == 0 {
                return Err(OptimizerError::AccessDenied {
                    target: "foreground_pid".to_string(),
                    detail: "Session 0 clients cannot report interactive desktop foreground PID"
                        .to_string(),
                });
            }
            if policy.enforce_trusted_foreground_exe
                && !client.is_elevated
                && !is_trusted_desktop_client(client, policy.service_exe_dir.as_deref())
            {
                let client_exe = client.exe_path.as_deref().unwrap_or("<unknown>");
                let expected_dir = policy
                    .service_exe_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "<service_dir>".to_string());
                return Err(OptimizerError::AccessDenied {
                    target: "foreground_pid".to_string(),
                    detail: format!(
                        "Foreground PID reports are restricted to the trusted SystemOptimizer.exe co-located with the service (client='{client_exe}', expected_dir='{expected_dir}')"
                    ),
                });
            }
            Ok(PermissionLevel::ForegroundReport)
        }

        // 3. Per-process mutations: elevated client allowed (subject to critical guard);
        //    standard user strictly restricted to same-SID, same-session, non-elevated targets.
        IpcCommand::SetProcessPriority
        | IpcCommand::SetProcessCpuSets
        | IpcCommand::SetProcessEfficiencyMode
        | IpcCommand::RestoreProcessOriginal
        | IpcCommand::TerminateProcess
        | IpcCommand::SuspendProcess
        | IpcCommand::ResumeProcess
        | IpcCommand::CleanProcessWorkingSet => {
            if client.is_elevated {
                return Ok(PermissionLevel::ElevatedProcessControl);
            }

            // Standard users may never request RealTime priority via the privileged service.
            if req.command == IpcCommand::SetProcessPriority
                && let Some(prio_val) = req.payload.get("priority")
                    && serde_json::from_value::<PriorityClass>(prio_val.clone()).ok()
                        == Some(PriorityClass::RealTime)
                    {
                        return Err(OptimizerError::AccessDenied {
                            target: format!("{:?}", req.command),
                            detail: "Setting RealTime priority requires an elevated Administrator client".to_string(),
                        });
                    }

            let Some(target) = target_process else {
                // Missing PID will be rejected as ProcessNotFound or InvalidArgument; still never escalate.
                return Err(OptimizerError::AccessDenied {
                    target: format!("{:?}", req.command),
                    detail: "Target process could not be verified as owned by the calling user; administrator elevation required".to_string(),
                });
            };

            if is_process_owned_non_elevated_by_client(client, target) {
                Ok(PermissionLevel::UserProcessControl)
            } else {
                Err(OptimizerError::AccessDenied {
                    target: format!("{} (pid:{})", target.name, target.pid),
                    detail: "Standard user clients may only modify non-elevated processes owned by the same Windows account in the same session. Relaunch GUI as Administrator for elevated or cross-user processes.".to_string(),
                })
            }
        }

        // 4. Bulk working set cleaning: elevated cleans all non-protected user processes;
        //    standard user is scoped strictly to own same-session non-elevated processes.
        IpcCommand::CleanAllUserWorkingSets => {
            if client.is_elevated {
                Ok(PermissionLevel::ElevatedProcessControl)
            } else if client.user_sid.is_some() && client.session_id != 0 {
                Ok(PermissionLevel::UserProcessControl)
            } else {
                Err(OptimizerError::AccessDenied {
                    target: "clean_all_user_working_sets".to_string(),
                    detail: "Unable to verify interactive user SID for scoped bulk memory cleaning"
                        .to_string(),
                })
            }
        }

        // 5. Global persistent configuration, rules, power plans, and database administration:
        //    strictly require an elevated Administrator client to prevent LocalSystem confused-deputy attacks.
        IpcCommand::UpsertRule
        | IpcCommand::DeleteRule
        | IpcCommand::UpsertWatchdogRule
        | IpcCommand::DeleteWatchdogRule
        | IpcCommand::UpsertPerformanceProfile
        | IpcCommand::DeletePerformanceProfile
        | IpcCommand::ActivatePerformanceMode
        | IpcCommand::ImportRulesBundle
        | IpcCommand::SetActivePowerPlan
        | IpcCommand::ClearOperationLogs
        | IpcCommand::UpdateAppConfig
        | IpcCommand::PurgeOldData
        | IpcCommand::ExportDataJson => {
            if client.is_elevated {
                Ok(PermissionLevel::SystemAdministration)
            } else {
                Err(OptimizerError::AccessDenied {
                    target: format!("{:?}", req.command),
                    detail: "Administrator privileges are required to modify global rules, performance modes, power plans, or service configuration. Please relaunch SystemOptimizer as Administrator.".to_string(),
                })
            }
        }
    }
}

/// Checks strictly whether `target` belongs to the same Windows user SID, same interactive session,
/// and is verified non-elevated (`Some(false)`). Unknown/inaccessible tokens are conservatively denied.
pub fn is_process_owned_non_elevated_by_client(
    client: &ClientIdentity,
    target: &ProcessInfo,
) -> bool {
    if target.is_critical || target.is_protected || target.access_limited {
        return false;
    }
    if target.is_elevated != Some(false) {
        return false;
    }
    if client.session_id == 0 || target.session_id != Some(client.session_id) {
        return false;
    }
    match (&client.user_sid, &target.user_sid) {
        (Some(client_sid), Some(target_sid)) => {
            !client_sid.is_empty() && client_sid.eq_ignore_ascii_case(target_sid)
        }
        _ => false,
    }
}

/// Redacts sensitive per-user fields (`exe_path`, `username`, `user_sid`) for processes belonging
/// to *other* interactive user sessions when queried by a non-elevated client, preventing
/// cross-user privacy disclosure via the `LocalSystem` service on multi-user systems.
pub fn redact_process_for_client(client: &ClientIdentity, proc_info: &mut ProcessInfo) {
    if client.is_elevated {
        return;
    }
    let is_other_interactive_session = proc_info
        .session_id
        .is_some_and(|s| s != 0 && s != client.session_id);
    if is_other_interactive_session {
        proc_info.exe_path = None;
        proc_info.username = None;
        proc_info.user_sid = None;
    }
}

/// Filters `operation_logs` for non-elevated clients so they see service automation logs and their
/// own IPC/GUI actions, without leaking interactive actions performed by other logged-in users.
pub fn is_operation_log_visible_to_client(
    client: &ClientIdentity,
    log: &OperationLogEntry,
) -> bool {
    if client.is_elevated {
        return true;
    }
    let actor = log.actor.as_str();
    let user_prefix = if let Some(rest) = actor.strip_prefix("ipc:") {
        Some(rest)
    } else {
        actor.strip_prefix("gui:")
    };
    let Some(rest) = user_prefix else {
        // System/service automation logs ("service", "rule_engine", "auto_memory", etc.) are shared status.
        return true;
    };
    // Match caller's own username prefix (e.g. `ipc:HOST\alice(pid:1234)`).
    if let Some(caller_user) = client.username.as_deref()
        && !caller_user.is_empty()
        && rest.to_ascii_lowercase().starts_with(&caller_user.to_ascii_lowercase())
    {
        return true;
    }
    // Match exact caller PID fallback (`ipc:pid:<pid>`).
    rest == format!("pid:{}", client.pid)
}

/// Filters candidate processes for bulk operations according to the granted `PermissionLevel`.
pub fn filter_processes_for_permission(
    client: &ClientIdentity,
    level: PermissionLevel,
    processes: &[ProcessInfo],
) -> Vec<ProcessInfo> {
    match level {
        PermissionLevel::ElevatedProcessControl | PermissionLevel::SystemAdministration => {
            processes.to_vec()
        }
        PermissionLevel::UserProcessControl => processes
            .iter()
            .filter(|p| is_process_owned_non_elevated_by_client(client, p))
            .cloned()
            .collect(),
        PermissionLevel::ReadOnly | PermissionLevel::ForegroundReport => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{ProcessIdentity, ProcessStatus};
    use serde_json::json;

    fn mk_client(elevated: bool, sid: &str, session: u32, exe: Option<&str>) -> ClientIdentity {
        ClientIdentity {
            pid: 5000,
            session_id: session,
            username: Some("HOST\\alice".into()),
            user_sid: Some(sid.into()),
            is_elevated: elevated,
            exe_path: exe.map(str::to_string),
        }
    }

    fn mk_proc(pid: u32, sid: Option<&str>, session: Option<u32>, elevated: Option<bool>) -> ProcessInfo {
        ProcessInfo {
            identity: ProcessIdentity::new(pid, pid as u64 * 100),
            pid,
            parent_pid: 1,
            name: "app.exe".into(),
            exe_path: Some("C:\\Apps\\app.exe".into()),
            start_time_unix_ms: None,
            cpu_usage_normalized_pct: 5.0,
            cpu_usage_single_core_pct: 40.0,
            working_set_bytes: 64 * 1024 * 1024,
            peak_working_set_bytes: 64 * 1024 * 1024,
            private_bytes: 32 * 1024 * 1024,
            pagefile_usage_bytes: 32 * 1024 * 1024,
            thread_count: 4,
            handle_count: 50,
            priority: Some(PriorityClass::Normal),
            efficiency_mode: Some(false),
            cpu_sets: vec![],
            affinity_mask: None,
            username: Some("HOST\\alice".into()),
            user_sid: sid.map(str::to_string),
            session_id: session,
            is_elevated: elevated,
            is_critical: false,
            is_protected: false,
            access_limited: false,
            status: ProcessStatus::Running,
            managed_by_rule: None,
            throttled_by_scheduler: false,
        }
    }

    #[test]
    fn standard_user_allowed_on_own_non_elevated_process_only() {
        let policy = AuthPolicy::for_test(true);
        let std_client = mk_client(false, "S-1-5-21-1000-1001", 1, None);
        let own_proc = mk_proc(100, Some("S-1-5-21-1000-1001"), Some(1), Some(false));
        let elevated_proc = mk_proc(101, Some("S-1-5-21-1000-1001"), Some(1), Some(true));
        let other_user_proc = mk_proc(102, Some("S-1-5-21-1000-1002"), Some(1), Some(false));
        let session0_proc = mk_proc(103, Some("S-1-5-21-1000-1001"), Some(0), Some(false));
        let unknown_elev_proc = mk_proc(104, Some("S-1-5-21-1000-1001"), Some(1), None);

        let req = IpcRequest::new(
            IpcCommand::SetProcessPriority,
            json!({ "pid": 100, "priority": "below_normal" }),
        );

        assert_eq!(
            authorize_command(&std_client, &req, Some(&own_proc), &policy).unwrap(),
            PermissionLevel::UserProcessControl
        );
        assert!(authorize_command(&std_client, &req, Some(&elevated_proc), &policy).is_err());
        assert!(authorize_command(&std_client, &req, Some(&other_user_proc), &policy).is_err());
        assert!(authorize_command(&std_client, &req, Some(&session0_proc), &policy).is_err());
        assert!(authorize_command(&std_client, &req, Some(&unknown_elev_proc), &policy).is_err());

        // RealTime denied even on own non-elevated process
        let rt_req = IpcRequest::new(
            IpcCommand::SetProcessPriority,
            json!({ "pid": 100, "priority": "real_time", "confirm_dangerous_realtime": true }),
        );
        assert!(authorize_command(&std_client, &rt_req, Some(&own_proc), &policy).is_err());
    }

    #[test]
    fn global_admin_commands_reject_standard_user_and_allow_elevated_admin() {
        let policy = AuthPolicy::for_test(true);
        let std_client = mk_client(false, "S-1-5-21-1000-1001", 1, None);
        let admin_client = mk_client(true, "S-1-5-21-1000-1001", 1, None);

        for cmd in [
            IpcCommand::UpsertRule,
            IpcCommand::DeleteRule,
            IpcCommand::UpsertWatchdogRule,
            IpcCommand::ActivatePerformanceMode,
            IpcCommand::SetActivePowerPlan,
            IpcCommand::ClearOperationLogs,
            IpcCommand::UpdateAppConfig,
            IpcCommand::PurgeOldData,
            IpcCommand::ExportDataJson,
        ] {
            let req = IpcRequest::new(cmd, json!({}));
            assert!(
                authorize_command(&std_client, &req, None, &policy).is_err(),
                "{cmd:?} must deny standard user"
            );
            assert_eq!(
                authorize_command(&admin_client, &req, None, &policy).unwrap(),
                PermissionLevel::SystemAdministration
            );
        }
    }

    #[test]
    fn non_elevated_cross_user_processes_and_logs_are_redacted() {
        let std_client = mk_client(false, "S-1-5-21-1000-1001", 1, None);
        let admin_client = mk_client(true, "S-1-5-21-1000-500", 1, None);

        let mut other_session_proc = mk_proc(200, Some("S-1-5-21-1000-2002"), Some(2), Some(false));
        other_session_proc.exe_path = Some("C:\\Users\\bob\\secret.exe".into());
        other_session_proc.username = Some("HOST\\bob".into());

        // Elevated admin sees full metadata
        let mut admin_copy = other_session_proc.clone();
        redact_process_for_client(&admin_client, &mut admin_copy);
        assert!(admin_copy.exe_path.is_some());

        // Standard user in Session 1 cannot see Session 2 user's exe_path/username/user_sid
        redact_process_for_client(&std_client, &mut other_session_proc);
        assert!(other_session_proc.exe_path.is_none());
        assert!(other_session_proc.username.is_none());
        assert!(other_session_proc.user_sid.is_none());

        // Own session process stays intact
        let mut own_proc = mk_proc(201, Some("S-1-5-21-1000-1001"), Some(1), Some(false));
        own_proc.exe_path = Some("C:\\Users\\alice\\app.exe".into());
        redact_process_for_client(&std_client, &mut own_proc);
        assert!(own_proc.exe_path.is_some());

        // Operation log visibility: service logs & own logs visible; other user's ipc logs hidden
        let sys_log = OperationLogEntry::new("rule", "rule_apply_priority", "rule_engine");
        let own_log = OperationLogEntry::new("process", "set_priority", "ipc:HOST\\alice(pid:5000)");
        let other_log = OperationLogEntry::new("process", "set_priority", "ipc:HOST\\bob(pid:7000)");
        assert!(is_operation_log_visible_to_client(&std_client, &sys_log));
        assert!(is_operation_log_visible_to_client(&std_client, &own_log));
        assert!(!is_operation_log_visible_to_client(&std_client, &other_log));
        assert!(is_operation_log_visible_to_client(&admin_client, &other_log));
    }

    #[test]
    fn untrusted_client_blocked_from_foreground_report_when_enforced() {
        let policy = AuthPolicy::for_test(true);
        let spoof_client = mk_client(
            false,
            "S-1-5-21-1000-1001",
            1,
            Some("C:\\Users\\Public\\spoof.exe"),
        );
        let req = IpcRequest::new(IpcCommand::ReportForegroundPid, json!({ "pid": 1234 }));
        assert!(authorize_command(&spoof_client, &req, None, &policy).is_err());
    }

    #[test]
    fn bulk_clean_filter_scopes_standard_user_strictly_to_own_non_elevated_processes() {
        let std_client = mk_client(false, "S-1-5-21-1000-1001", 1, None);
        let procs = vec![
            mk_proc(100, Some("S-1-5-21-1000-1001"), Some(1), Some(false)),
            mk_proc(101, Some("S-1-5-21-1000-1001"), Some(1), Some(true)),
            mk_proc(102, Some("S-1-5-21-1000-9999"), Some(1), Some(false)),
            mk_proc(103, Some("S-1-5-21-1000-1001"), Some(2), Some(false)),
        ];
        let scoped = filter_processes_for_permission(&std_client, PermissionLevel::UserProcessControl, &procs);
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].pid, 100);
    }
}
