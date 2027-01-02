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

enum SendAttemptError {
    /// Failed while writing to a previously-cached pipe handle before server saw the request.
    /// Safe to reconnect and retry even for mutating commands.
    StaleBeforeSend(OptimizerError),
    /// Request was already transmitted (or connection could not be established).
    /// Only safe to auto-retry for read-only / idempotent commands.
    AfterSendOrConnect(OptimizerError),
}

impl SendAttemptError {
    fn into_inner(self) -> OptimizerError {
        match self {
            Self::StaleBeforeSend(e) | Self::AfterSendOrConnect(e) => e,
        }
    }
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

    /// Sends a typed command with JSON payload and waits for the matching response.
    ///
    /// Retry safety policy:
    /// - Read-only commands retry once automatically on transport/timeout failures after reconnecting.
    /// - Mutating commands (e.g., `SuspendProcess`, `TerminateProcess`, `CleanAllUserWorkingSets`)
    ///   ONLY retry if a previously-cached keepalive pipe broke *before* the request could be written,
    ///   preventing non-idempotent double execution (such as double-suspending a process on timeout).
    pub async fn send_command(&self, command: IpcCommand, payload: Value) -> Result<Value> {
        let request = IpcRequest::new(command, payload);
        match self.send_once(&request).await {
            Ok(resp) => Self::unwrap_response(resp, &request.request_id, command),
            Err(attempt_err) => {
                let can_retry = match &attempt_err {
                    SendAttemptError::StaleBeforeSend(_) => true,
                    SendAttemptError::AfterSendOrConnect(err) => {
                        !command.is_mutating() && !matches!(err, OptimizerError::Serialization(_))
                    }
                };
                if !can_retry {
                    return Err(attempt_err.into_inner());
                }

                // Drop stale pipe handle and try one clean reconnect before reporting failure.
                *self.connection.lock().await = None;
                tracing::debug!(
                    command = ?command,
                    error = %attempt_err.into_inner(),
                    "IPC send failed safely; attempting single reconnect retry"
                );
                let resp = self
                    .send_once(&request)
                    .await
                    .map_err(SendAttemptError::into_inner)?;
                Self::unwrap_response(resp, &request.request_id, command)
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

    async fn send_once(&self, request: &IpcRequest) -> std::result::Result<IpcResponse, SendAttemptError> {
        let frame = encode_frame(request).map_err(SendAttemptError::AfterSendOrConnect)?;
        let mut guard = self.connection.lock().await;

        let used_cached_conn = guard.is_some();
        if guard.is_none() {
            let pipe = self
                .connect_with_retry()
                .await
                .map_err(SendAttemptError::AfterSendOrConnect)?;
            *guard = Some(pipe);
        }

        let pipe = guard.as_mut().ok_or_else(|| {
            SendAttemptError::AfterSendOrConnect(OptimizerError::IpcError(
                "Pipe connection unavailable".into(),
            ))
        })?;

        // Phase 1: Write request frame (if a cached pipe broke here, the server never saw it).
        let write_res = tokio::time::timeout(self.timeout, async {
            pipe.write_all(&frame).await?;
            pipe.flush().await?;
            Ok::<(), std::io::Error>(())
        })
        .await;

        match write_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                *guard = None;
                let err = OptimizerError::Io(e);
                return Err(if used_cached_conn {
                    SendAttemptError::StaleBeforeSend(err)
                } else {
                    SendAttemptError::AfterSendOrConnect(err)
                });
            }
            Err(_) => {
                *guard = None;
                return Err(SendAttemptError::AfterSendOrConnect(
                    OptimizerError::Timeout(format!(
                        "IPC request {:?} write timed out after {:?}",
                        request.command, self.timeout
                    )),
                ));
            }
        }

        // Phase 2: Read response frame (request has been sent to the pipe).
        let read_future = async {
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

        match tokio::time::timeout(self.timeout, read_future).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(e)) => {
                *guard = None;
                Err(SendAttemptError::AfterSendOrConnect(e))
            }
            Err(_) => {
                *guard = None;
                Err(SendAttemptError::AfterSendOrConnect(
                    OptimizerError::Timeout(format!(
                        "IPC request {:?} timed out after {:?}",
                        request.command, self.timeout
                    )),
                ))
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

    fn unwrap_response(
        resp: IpcResponse,
        expected_request_id: &str,
        command: IpcCommand,
    ) -> Result<Value> {
        if resp.version != IPC_PROTOCOL_VERSION {
            return Err(OptimizerError::ProtocolVersionMismatch {
                expected: IPC_PROTOCOL_VERSION,
                actual: resp.version,
            });
        }
        // Older v0.2.x services respond with request_id="malformed" when receiving an unknown newer
        // IpcCommand variant; surface a clear version-mismatch error instead of a raw ID mismatch.
        if !resp.success && resp.request_id == "malformed" {
            return Err(OptimizerError::UnsupportedOperation {
                api: format!("ipc:{command:?}"),
                reason: "The running background Windows Service is an older version that does not support this command. Please upgrade or reinstall the background service to match the desktop GUI version.".to_string(),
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

    #[tokio::test]
    async fn mutating_command_does_not_retry_on_timeout_while_readonly_retries() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingSlowHandler {
            suspend_calls: Arc<AtomicUsize>,
            ping_calls: Arc<AtomicUsize>,
        }

        impl IpcHandler for CountingSlowHandler {
            fn handle_request(&self, _client: &ClientIdentity, request: IpcRequest) -> IpcResponse {
                match request.command {
                    IpcCommand::SuspendProcess => {
                        self.suspend_calls.fetch_add(1, Ordering::SeqCst);
                        // Exceed client's 150ms timeout so client times out after request was sent.
                        std::thread::sleep(Duration::from_millis(320));
                        IpcResponse::ok(request.request_id, serde_json::json!({ "ok": true }))
                    }
                    IpcCommand::Ping => {
                        let attempt = self.ping_calls.fetch_add(1, Ordering::SeqCst);
                        if attempt == 0 {
                            std::thread::sleep(Duration::from_millis(320));
                        }
                        IpcResponse::ok(request.request_id, serde_json::json!({ "pong": true }))
                    }
                    _ => IpcResponse::err(
                        request.request_id,
                        &OptimizerError::InvalidArgument("unused".into()),
                    ),
                }
            }
        }

        let pipe_name = format!(
            r"\\.\pipe\RustSystemOptimizer_RetryPolicy_{}",
            std::process::id()
        );
        let suspend_calls = Arc::new(AtomicUsize::new(0));
        let ping_calls = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(CountingSlowHandler {
            suspend_calls: Arc::clone(&suspend_calls),
            ping_calls: Arc::clone(&ping_calls),
        });

        let (tx, rx) = watch::channel(false);
        let srv = IpcServer::new(pipe_name.clone());
        let srv_task = tokio::spawn(async move {
            let _ = srv.run(handler, rx).await;
        });
        tokio::time::sleep(Duration::from_millis(100)).await;

        let client = IpcClient::new(pipe_name, Duration::from_millis(150));

        // 1. Mutating SuspendProcess times out -> MUST NOT be retried (would double-suspend!)
        let mut_res = client
            .send_command(IpcCommand::SuspendProcess, serde_json::json!({ "pid": 1234 }))
            .await;
        assert!(mut_res.is_err(), "mutating timeout should fail");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            suspend_calls.load(Ordering::SeqCst),
            1,
            "mutating command must never be retried after timeout"
        );

        // 2. Read-only Ping times out on attempt 1 -> retries cleanly and succeeds on attempt 2!
        let ping_res = client.send_command(IpcCommand::Ping, Value::Null).await;
        assert!(ping_res.is_ok(), "read-only Ping should succeed on retry: {ping_res:?}");
        assert_eq!(ping_calls.load(Ordering::SeqCst), 2);

        let _ = tx.send(true);
        let _ = srv_task.await;
    }

    #[test]
    fn translates_legacy_malformed_response_into_friendly_version_mismatch() {
        let resp = IpcResponse::err(
            "malformed".to_string(),
            &OptimizerError::IpcError("unknown variant `clear_operation_logs`".into()),
        );
        let err = IpcClient::unwrap_response(resp, "req-123", IpcCommand::ClearOperationLogs)
            .expect_err("should map legacy malformed response to UnsupportedOperation");
        assert!(matches!(err, OptimizerError::UnsupportedOperation { .. }));
        assert!(err.to_string().contains("older version"));
    }
}
