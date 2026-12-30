//! Async Windows Named Pipe client with timeout, retry on pipe-busy, request ID matching,
//! and automatic reconnect recovery.

use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::Mutex;

use optimizer_common::{OptimizerError, Result};

use crate::protocol::{
    encode_frame, IpcCommand, IpcRequest, IpcResponse, IPC_PROTOCOL_VERSION, MAX_IPC_MESSAGE_BYTES,
};

const ERROR_PIPE_BUSY: i32 = 231;

/// Reconnecting async client communicating with `SystemOptimizerService.exe` over Named Pipe.
pub struct IpcClient {
    pipe_name: String,
    timeout: Duration,
    connection: Mutex<Option<NamedPipeClient>>,
}

impl IpcClient {
    pub fn new(pipe_name: impl Into<String>, timeout: Duration) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            timeout,
            connection: Mutex::new(None),
        }
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    /// Sends a typed command with JSON payload and waits for the matching response,
    /// reconnecting once automatically if the pipe broke between calls.
    pub async fn send_command(&self, command: IpcCommand, payload: Value) -> Result<Value> {
        let request = IpcRequest::new(command, payload);
        match self.send_once(&request).await {
            Ok(resp) => Self::unwrap_response(resp, &request.request_id),
            Err(first_err) => {
                // Drop stale pipe handle and try one clean reconnect before reporting failure.
                *self.connection.lock().await = None;
                tracing::debug!(error = %first_err, "IPC send failed; attempting reconnect");
                let resp = self.send_once(&request).await?;
                Self::unwrap_response(resp, &request.request_id)
            }
        }
    }

    /// Probes whether the background Windows Service is reachable.
    pub async fn ping(&self) -> bool {
        self.send_command(IpcCommand::Ping, Value::Null).await.is_ok()
    }

    /// Explicitly disconnects the cached pipe handle.
    pub async fn disconnect(&self) {
        *self.connection.lock().await = None;
    }

    async fn send_once(&self, request: &IpcRequest) -> Result<IpcResponse> {
        let frame = encode_frame(request)?;
        let mut guard = self.connection.lock().await;

        if guard.is_none() {
            let pipe = self.connect_with_retry().await?;
            *guard = Some(pipe);
        }

        let pipe = guard
            .as_mut()
            .ok_or_else(|| OptimizerError::IpcError("Pipe connection unavailable".into()))?;

        let io_future = async {
            pipe.write_all(&frame).await?;
            pipe.flush().await?;

            let mut len_buf = [0u8; 4];
            pipe.read_exact(&mut len_buf).await?;
            let resp_len = u32::from_le_bytes(len_buf) as usize;
            if resp_len == 0 || resp_len > MAX_IPC_MESSAGE_BYTES {
                return Err(OptimizerError::IpcError(format!(
                    "Invalid IPC response length: {resp_len}"
                )));
            }

            let mut resp_buf = vec![0u8; resp_len];
            pipe.read_exact(&mut resp_buf).await?;
            let resp: IpcResponse = serde_json::from_slice(&resp_buf)?;
            Ok(resp)
        };

        match tokio::time::timeout(self.timeout, io_future).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(e)) => {
                *guard = None;
                Err(e)
            }
            Err(_) => {
                *guard = None;
                Err(OptimizerError::Timeout(format!(
                    "IPC request {:?} timed out after {:?}",
                    request.command, self.timeout
                )))
            }
        }
    }

    async fn connect_with_retry(&self) -> Result<NamedPipeClient> {
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            match ClientOptions::new().open(&self.pipe_name) {
                Ok(client) => return Ok(client),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(OptimizerError::Timeout(format!(
                            "Timed out waiting for busy pipe '{}'",
                            self.pipe_name
                        )));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => {
                    return Err(OptimizerError::IpcError(format!(
                        "Cannot connect to service pipe '{}': {e}",
                        self.pipe_name
                    )));
                }
            }
        }
    }

    fn unwrap_response(resp: IpcResponse, expected_request_id: &str) -> Result<Value> {
        if resp.version != IPC_PROTOCOL_VERSION {
            return Err(OptimizerError::ProtocolVersionMismatch {
                expected: IPC_PROTOCOL_VERSION,
                actual: resp.version,
            });
        }
        if resp.request_id != expected_request_id {
            return Err(OptimizerError::IpcError(format!(
                "Mismatched IPC request_id: expected {expected_request_id}, got {}",
                resp.request_id
            )));
        }
        if resp.success {
            Ok(resp.data)
        } else if let Some(err) = resp.error {
            Err(OptimizerError::IpcError(format!("[{}] {}", err.code, err.message)))
        } else {
            Err(OptimizerError::IpcError("IPC command failed without error payload".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::ClientIdentity;
    use crate::server::{IpcHandler, IpcServer};
    use std::sync::Arc;
    use tokio::sync::watch;

    struct EchoHandler;
    impl IpcHandler for EchoHandler {
        fn handle_request(&self, client: &ClientIdentity, request: IpcRequest) -> IpcResponse {
            match request.command {
                IpcCommand::Ping => IpcResponse::ok(
                    request.request_id,
                    serde_json::json!({
                        "pong": true,
                        "client_pid": client.pid,
                        "client_user": client.username,
                    }),
                ),
                _ => IpcResponse::err(
                    request.request_id,
                    &OptimizerError::InvalidArgument("unsupported in echo test".into()),
                ),
            }
        }
    }

    #[tokio::test]
    async fn real_windows_named_pipe_server_and_client_roundtrip() {
        let pipe_name = format!(r"\\.\pipe\RustSystemOptimizer_Test_{}", std::process::id());
        let (tx, rx) = watch::channel(false);

        let srv = IpcServer::new(pipe_name.clone());
        let srv_task = tokio::spawn(async move {
            srv.run(Arc::new(EchoHandler), rx).await.expect("server run");
        });

        // Wait briefly for listener creation.
        tokio::time::sleep(Duration::from_millis(120)).await;

        let client = IpcClient::new(pipe_name, Duration::from_secs(3));
        let data = client
            .send_command(IpcCommand::Ping, Value::Null)
            .await
            .expect("ping over real Windows Named Pipe");

        assert_eq!(data["pong"], serde_json::json!(true));
        assert_eq!(data["client_pid"], serde_json::json!(std::process::id()));

        let _ = tx.send(true);
        let _ = srv_task.await;
    }
}
