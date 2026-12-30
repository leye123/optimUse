//! Secure, versioned Windows Named Pipe IPC between `SystemOptimizer.exe` (GUI)
//! and `SystemOptimizerService.exe` (background Windows Service).
//!
//! Security guarantees (Section 7):
//! - Protected SDDL DACL restricting pipe access to LocalSystem, Administrators, and Interactive Local Users.
//! - Kernel-level `PIPE_REJECT_REMOTE_CLIENTS` preventing SMB network access.
//! - Per-connection client verification via `GetNamedPipeClientProcessId` + process token SID & elevation check.
//! - Strict allowlisted command enum (zero arbitrary Win32 or shell invocation).
//! - Length-prefixed JSON framing with hard 4 MiB ceiling, protocol version validation, request UUIDs, and timeouts.

pub mod client;
pub mod protocol;
pub mod security;
pub mod server;

pub use client::IpcClient;
pub use protocol::{
    IpcCommand, IpcRequest, IpcResponse, DEFAULT_PIPE_NAME, IPC_PROTOCOL_VERSION,
    MAX_IPC_MESSAGE_BYTES,
};
pub use security::{is_trusted_desktop_client, ClientIdentity};
pub use server::{IpcHandler, IpcServer};
