//! Internal event definitions emitted by monitoring, rule execution, and memory management.

use serde::{Deserialize, Serialize};

use crate::models::{
    OperationLogEntry, ProcessDeltaUpdate, SystemSnapshot, WorkingSetCleanResult,
};

/// Real-time events broadcast from backend runtime to IPC subscribers and GUI frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SystemEvent {
    /// Periodic unified system metrics snapshot.
    SystemSnapshot(Box<SystemSnapshot>),
    /// Incremental process table delta update.
    ProcessDelta(ProcessDeltaUpdate),
    /// Working set memory cleanup completion record.
    MemoryCleaned(WorkingSetCleanResult),
    /// Audit / operation log record created by user action or automation.
    OperationLogged(OperationLogEntry),
    /// Service connection or operational mode changed.
    ServiceStatusChanged {
        connected: bool,
        mode: String,
    },
}
