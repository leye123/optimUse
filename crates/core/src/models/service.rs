//! Background service status and audit operation log models.

use serde::{Deserialize, Serialize};

use crate::models::process::OperationStatus;

/// Live operational status of the background Windows Service and IPC link.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatusInfo {
    pub connected_to_service: bool,
    pub service_installed: bool,
    pub service_running: bool,
    pub service_version: String,
    pub is_elevated: bool,
    /// `"service"` when GUI communicates with `SystemOptimizerService.exe`,
    /// or `"local_fallback"` when running standalone in user space.
    pub mode: String,
    pub pipe_name: String,
    pub uptime_secs: u64,
    pub active_rules_count: usize,
    pub throttled_processes_count: usize,
    pub dynamic_scheduler_enabled: bool,
    pub dynamic_scheduler_dry_run: bool,
    pub active_performance_mode: String,
    /// True when the interactive GUI is actively reporting foreground window PID to Session 0 service.
    #[serde(default)]
    pub foreground_pid_synced: bool,
    /// True when system CPU telemetry is fresh and valid (false when stale/unavailable/error).
    #[serde(default = "default_true")]
    pub monitor_healthy: bool,
    /// Optional human-readable warning when telemetry is degraded or stale.
    #[serde(default)]
    pub monitor_status_detail: Option<String>,
}

fn default_true() -> bool {
    true
}

/// Audit log record persisted in SQLite `operation_logs` and rendered in the Logs view.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationLogEntry {
    pub id: i64,
    pub timestamp_ms: i64,
    /// Category: `"process"`, `"memory"`, `"rule"`, `"scheduler"`, `"performance_mode"`, `"service"`, `"ipc"`.
    pub category: String,
    /// Action name, e.g. `"set_priority"`, `"set_cpu_sets"`, `"empty_working_set"`, `"throttle"`.
    pub action: String,
    pub target_pid: Option<u32>,
    pub target_process: Option<String>,
    pub before_value: Option<String>,
    pub after_value: Option<String>,
    pub success: bool,
    #[serde(default)]
    pub status: Option<OperationStatus>,
    pub dry_run: bool,
    pub error_message: Option<String>,
    /// Who initiated the action: `"user"`, `"rule_engine"`, `"dynamic_scheduler"`, `"auto_memory"`, `"ipc_client"`.
    pub actor: String,
}

impl OperationLogEntry {
    pub fn new(
        category: impl Into<String>,
        action: impl Into<String>,
        actor: impl Into<String>,
    ) -> Self {
        Self {
            id: 0,
            timestamp_ms: chrono::Utc::now().timestamp_millis(),
            category: category.into(),
            action: action.into(),
            target_pid: None,
            target_process: None,
            before_value: None,
            after_value: None,
            success: true,
            status: Some(OperationStatus::Success),
            dry_run: false,
            error_message: None,
            actor: actor.into(),
        }
    }
}
