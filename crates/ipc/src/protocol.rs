//! Versioned, allowlisted IPC request/response wire protocol and framing helpers.

use optimizer_common::error::ErrorPayload;
use optimizer_common::{OptimizerError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Current wire protocol version validated on every message.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

/// Default Windows Named Pipe path shared by GUI and background service.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\RustSystemOptimizer_v1";

/// Maximum frame payload size (4 MiB) to guard against memory exhaustion.
pub const MAX_IPC_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Strictly allowlisted IPC commands. Arbitrary Win32 calls or shell strings are impossible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcCommand {
    Ping,
    GetServiceStatus,
    GetSystemStaticInfo,
    GetSystemSnapshot,
    GetSystemHistory,
    GetMemoryInfo,
    GetMemoryHistory,
    GetMemoryCleanHistory,
    GetMemoryCleanEffectiveness,
    GetAdvancedMemoryCapabilities,
    GetProcessList,
    GetProcessDetail,
    SetProcessPriority,
    SetProcessCpuSets,
    SetProcessEfficiencyMode,
    RestoreProcessOriginal,
    TerminateProcess,
    SuspendProcess,
    ResumeProcess,
    CleanProcessWorkingSet,
    CleanAllUserWorkingSets,
    ListRules,
    UpsertRule,
    DeleteRule,
    GetRuleConflicts,
    GetSchedulerSnapshot,
    ListWatchdogRules,
    UpsertWatchdogRule,
    DeleteWatchdogRule,
    GetWatchdogAlerts,
    ListPerformanceProfiles,
    UpsertPerformanceProfile,
    DeletePerformanceProfile,
    ActivatePerformanceMode,
    ExportRulesBundle,
    ImportRulesBundle,
    ListPowerPlans,
    SetActivePowerPlan,
    GetOperationLogs,
    ClearOperationLogs,
    ExportLogsCsv,
    ReportForegroundPid,
    GetAppConfig,
    UpdateAppConfig,
    PurgeOldData,
    ExportDataJson,
}

impl IpcCommand {
    /// Returns true if this command mutates system state, processes, rules, or configuration
    /// and therefore must be permission-checked and audit-logged.
    pub fn is_mutating(self) -> bool {
        matches!(
            self,
            Self::SetProcessPriority
                | Self::SetProcessCpuSets
                | Self::SetProcessEfficiencyMode
                | Self::RestoreProcessOriginal
                | Self::TerminateProcess
                | Self::SuspendProcess
                | Self::ResumeProcess
                | Self::CleanProcessWorkingSet
                | Self::CleanAllUserWorkingSets
                | Self::UpsertRule
                | Self::DeleteRule
                | Self::UpsertWatchdogRule
                | Self::DeleteWatchdogRule
                | Self::UpsertPerformanceProfile
                | Self::DeletePerformanceProfile
                | Self::ActivatePerformanceMode
                | Self::ImportRulesBundle
                | Self::SetActivePowerPlan
                | Self::ClearOperationLogs
                | Self::UpdateAppConfig
                | Self::PurgeOldData
        )
    }

    /// Returns true for high-impact process termination/suspension commands that require
    /// either an elevated caller or verified same-session ownership.
    pub fn is_privileged_control(self) -> bool {
        matches!(
            self,
            Self::TerminateProcess | Self::SuspendProcess | Self::ResumeProcess
        )
    }
}

/// Unified IPC request envelope (Section 7).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcRequest {
    pub version: u32,
    pub request_id: String,
    pub command: IpcCommand,
    #[serde(default)]
    pub payload: Value,
}

impl IpcRequest {
    pub fn new(command: IpcCommand, payload: Value) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            request_id: Uuid::new_v4().to_string(),
            command,
            payload,
        }
    }

    /// Validates protocol version and basic structural invariants.
    pub fn validate(&self) -> Result<()> {
        if self.version != IPC_PROTOCOL_VERSION {
            return Err(OptimizerError::ProtocolVersionMismatch {
                expected: IPC_PROTOCOL_VERSION,
                actual: self.version,
            });
        }
        if self.request_id.trim().is_empty() || self.request_id.len() > 128 {
            return Err(OptimizerError::InvalidArgument(
                "Invalid IPC request_id".to_string(),
            ));
        }
        Ok(())
    }
}

/// Unified IPC response envelope (Section 7).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub version: u32,
    pub request_id: String,
    pub success: bool,
    pub data: Value,
    pub error: Option<ErrorPayload>,
}

impl IpcResponse {
    pub fn ok(request_id: String, data: Value) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            request_id,
            success: true,
            data,
            error: None,
        }
    }

    pub fn err(request_id: String, err: &OptimizerError) -> Self {
        Self {
            version: IPC_PROTOCOL_VERSION,
            request_id,
            success: false,
            data: Value::Null,
            error: Some(err.to_payload()),
        }
    }
}

/// Encodes a serializable IPC frame with a 4-byte little-endian length prefix.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(msg)?;
    if body.len() > MAX_IPC_MESSAGE_BYTES {
        return Err(OptimizerError::IpcError(format!(
            "IPC frame size {} exceeds maximum {} bytes",
            body.len(),
            MAX_IPC_MESSAGE_BYTES
        )));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_protocol_version_and_framing() {
        let req = IpcRequest::new(IpcCommand::Ping, serde_json::json!({}));
        assert!(req.validate().is_ok());
        let frame = encode_frame(&req).expect("encode");
        assert!(frame.len() > 4);

        let mut bad = req;
        bad.version = 99;
        assert!(matches!(
            bad.validate(),
            Err(OptimizerError::ProtocolVersionMismatch {
                expected: 1,
                actual: 99
            })
        ));
    }
}
