//! Unified error types for all Rust System Optimizer modules.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified crate result alias.
pub type Result<T> = std::result::Result<T, OptimizerError>;

/// Structured application error type covering Win32 API calls, IPC, storage,
/// configuration, security guards, and service management.
#[derive(Debug, Error)]
pub enum OptimizerError {
    /// Access denied while opening or modifying a system resource or process.
    #[error("Access denied for {target}: {detail}")]
    AccessDenied { target: String, detail: String },

    /// Target process no longer exists or its PID has been reused.
    #[error("Process {pid} not found or exited")]
    ProcessNotFound { pid: u32 },

    /// Operation blocked by the critical / protected process safety policy.
    #[error("Operation blocked on protected process '{name}': {reason}")]
    ProtectedProcess { name: String, reason: String },

    /// Requested Windows API or feature is unsupported on this host OS/hardware.
    #[error("Unsupported operation ({api}): {reason}")]
    UnsupportedOperation { api: String, reason: String },

    /// Raw Win32 API failure carrying the Win32 error code and formatted message.
    #[error("Win32 API {api} failed (code {code:#010X}): {message}")]
    Win32Error {
        api: &'static str,
        code: u32,
        message: String,
    },

    /// Caller provided invalid input parameters.
    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    /// Configuration read, parse, or validation error.
    #[error("Configuration error: {0}")]
    ConfigError(String),

    /// SQLite database or persistence error.
    #[error("Storage error: {0}")]
    StorageError(String),

    /// Named pipe or IPC framing/transport error.
    #[error("IPC error: {0}")]
    IpcError(String),

    /// Client and server IPC protocol versions do not match.
    #[error("IPC protocol version mismatch: expected {expected}, received {actual}")]
    ProtocolVersionMismatch { expected: u32, actual: u32 },

    /// Operation exceeded its configured timeout.
    #[error("Operation timed out: {0}")]
    Timeout(String),

    /// Windows Service Control Manager error.
    #[error("Windows service error: {0}")]
    ServiceError(String),

    /// Online update check, download, or checksum verification error.
    #[error("Update error: {0}")]
    UpdateError(String),

    /// Standard I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization/deserialization error.
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Serializable error payload sent across IPC and Tauri boundaries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
    pub recoverable: bool,
}

impl OptimizerError {
    /// Returns a stable machine-readable error code for IPC and UI handling.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::AccessDenied { .. } => "ACCESS_DENIED",
            Self::ProcessNotFound { .. } => "PROCESS_NOT_FOUND",
            Self::ProtectedProcess { .. } => "PROTECTED_PROCESS",
            Self::UnsupportedOperation { .. } => "UNSUPPORTED_OPERATION",
            Self::Win32Error { .. } => "WIN32_ERROR",
            Self::InvalidArgument(_) => "INVALID_ARGUMENT",
            Self::ConfigError(_) => "CONFIG_ERROR",
            Self::StorageError(_) => "STORAGE_ERROR",
            Self::IpcError(_) => "IPC_ERROR",
            Self::ProtocolVersionMismatch { .. } => "PROTOCOL_VERSION_MISMATCH",
            Self::Timeout(_) => "TIMEOUT",
            Self::ServiceError(_) => "SERVICE_ERROR",
            Self::UpdateError(_) => "UPDATE_ERROR",
            Self::Io(_) => "IO_ERROR",
            Self::Serialization(_) => "SERIALIZATION_ERROR",
        }
    }

    /// Indicates whether the error is expected during normal monitoring
    /// (for example, a transient process exiting or lacking privilege for a PPL process)
    /// and should not abort batch enumeration or background loops.
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            Self::AccessDenied { .. }
                | Self::ProcessNotFound { .. }
                | Self::ProtectedProcess { .. }
                | Self::UnsupportedOperation { .. }
                | Self::Timeout(_)
                | Self::UpdateError(_)
        )
    }

    /// Converts this error into a structured wire payload.
    pub fn to_payload(&self) -> ErrorPayload {
        ErrorPayload {
            code: self.error_code().to_string(),
            message: self.to_string(),
            recoverable: self.is_recoverable(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_and_recoverability() {
        let err = OptimizerError::ProcessNotFound { pid: 1234 };
        assert_eq!(err.error_code(), "PROCESS_NOT_FOUND");
        assert!(err.is_recoverable());

        let err2 = OptimizerError::StorageError("disk full".into());
        assert_eq!(err2.error_code(), "STORAGE_ERROR");
        assert!(!err2.is_recoverable());
    }
}
