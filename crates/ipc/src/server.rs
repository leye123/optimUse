//! Async Tokio Windows Named Pipe server with SDDL access control, remote-client rejection,
//! per-connection identity verification, length-capped framing, and clean shutdown.

use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{watch, Semaphore};

use optimizer_common::{OptimizerError, Result};

use crate::protocol::{encode_frame, IpcRequest, IpcResponse, MAX_IPC_MESSAGE_BYTES};
use crate::security::{verify_pipe_client, ClientIdentity};

/// Default upper bound on concurrent local Named Pipe clients to prevent local handle/task DoS.
pub const DEFAULT_MAX_CONCURRENT_CLIENTS: usize = 32;
/// Default idle timeout before closing an inactive Named Pipe client (clients transparently reconnect).
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// Default write/flush timeout preventing a stalled reader from pinning server tasks.
pub const DEFAULT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Handler trait implemented by the background Windows Service runtime to process verified requests.
pub trait IpcHandler: Send + Sync + 'static {
    fn handle_request(&self, client: &ClientIdentity, request: IpcRequest) -> IpcResponse;
}

/// Async Named Pipe server managing concurrent verified local GUI clients.
pub struct IpcServer {
    pipe_name: String,
    max_concurrent_clients: usize,
    idle_timeout: Duration,
    write_timeout: Duration,
}

impl IpcServer {
    pub fn new(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            max_concurrent_clients: DEFAULT_MAX_CONCURRENT_CLIENTS,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
        }
    }

    pub fn with_max_concurrent_clients(mut self, max_clients: usize) -> Self {
        self.max_concurrent_clients = max_clients.max(1);
        self
    }

    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout.max(Duration::from_millis(50));
        self
    }

    pub fn with_write_timeout(mut self, timeout: Duration) -> Self {
        self.write_timeout = timeout.max(Duration::from_millis(50));
        self
    }

    /// Runs the accept loop until `shutdown_rx` signals `true`.
    pub async fn run<H: IpcHandler>(
        &self,
        handler: Arc<H>,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<()> {
        let mut first_instance = true;
        let mut server = create_secure_pipe_instance(&self.pipe_name, first_instance)?;
        first_instance = false;
        let conn_semaphore = Arc::new(Semaphore::new(self.max_concurrent_clients));
        let idle_timeout = self.idle_timeout;
        let write_timeout = self.write_timeout;

        tracing::info!(
            pipe = %self.pipe_name,
            max_clients = self.max_concurrent_clients,
            idle_timeout_secs = idle_timeout.as_secs(),
            "Secured Named Pipe IPC server listening"
        );

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        tracing::info!(pipe = %self.pipe_name, "Named Pipe IPC server shutting down");
                        break;
                    }
                }
                conn_res = server.connect() => {
                    match conn_res {
                        Ok(()) => {
                            let connected_pipe = server;
                            // Immediately create the next listening instance so clients never stall.
                            server = create_secure_pipe_instance(&self.pipe_name, first_instance)?;

                            let Ok(permit) = Arc::clone(&conn_semaphore).try_acquire_owned() else {
                                tracing::warn!(
                                    pipe = %self.pipe_name,
                                    max_clients = self.max_concurrent_clients,
                                    "IPC concurrent client limit reached; rejecting excess connection"
                                );
                                drop(connected_pipe);
                                continue;
                            };

                            let h = Arc::clone(&handler);
                            let client_shutdown = shutdown_rx.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                if let Err(e) = handle_client_connection(
                                    connected_pipe,
                                    h,
                                    client_shutdown,
                                    idle_timeout,
                                    write_timeout,
                                )
                                .await
                                {
                                    tracing::debug!(error = %e, "IPC client connection ended");
                                }
                            });
                        }
                        Err(err) => {
                            tracing::error!(error = %err, "Named Pipe connect() failed; recreating listener");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                            server = create_secure_pipe_instance(&self.pipe_name, false)?;
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

fn create_secure_pipe_instance(pipe_name: &str, first_instance: bool) -> Result<NamedPipeServer> {
    let mut sec = crate::security::PipeSecurityAttributes::build_restricted()?;
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first_instance)
        .reject_remote_clients(true)
        .in_buffer_size(65_536)
        .out_buffer_size(65_536);

    // SAFETY: `sec.as_mut_ptr()` points to a valid `SECURITY_ATTRIBUTES` with an owned
    // `SECURITY_DESCRIPTOR` alive across the synchronous `CreateNamedPipeW` call inside Tokio.
    let server = unsafe { opts.create_with_security_attributes_raw(pipe_name, sec.as_mut_ptr()) }
        .map_err(|e| {
            OptimizerError::IpcError(format!("Failed to create secured pipe '{pipe_name}': {e}"))
        })?;
    Ok(server)
}

async fn write_frame_with_timeout(
    pipe: &mut NamedPipeServer,
    encoded: &[u8],
    write_timeout: Duration,
) -> Result<()> {
    tokio::time::timeout(write_timeout, async {
        pipe.write_all(encoded).await?;
        pipe.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| OptimizerError::Timeout("Timed out writing IPC response to client".into()))?
    .map_err(OptimizerError::Io)
}

async fn handle_client_connection<H: IpcHandler>(
    mut pipe: NamedPipeServer,
    handler: Arc<H>,
    mut shutdown_rx: watch::Receiver<bool>,
    idle_timeout: Duration,
    write_timeout: Duration,
) -> Result<()> {
    let raw_handle = pipe.as_raw_handle() as isize;
    let client = verify_pipe_client(raw_handle)?;

    tracing::debug!(
        pid = client.pid,
        session_id = client.session_id,
        user = ?client.username,
        elevated = client.is_elevated,
        "Verified IPC client connected"
    );

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let mut len_buf = [0u8; 4];
        let read_header = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = tokio::time::timeout(idle_timeout, pipe.read_exact(&mut len_buf)) => res,
        };

        match read_header {
            Ok(Ok(_)) => {}
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => break,
            Ok(Err(e)) => return Err(OptimizerError::Io(e)),
            Err(_) => {
                tracing::debug!(
                    pid = client.pid,
                    idle_secs = idle_timeout.as_secs(),
                    "Closing idle IPC client connection"
                );
                break;
            }
        }

        let frame_len = u32::from_le_bytes(len_buf) as usize;
        if frame_len == 0 || frame_len > MAX_IPC_MESSAGE_BYTES {
            let err = OptimizerError::IpcError(format!(
                "Rejected IPC frame of invalid length {frame_len} (max {MAX_IPC_MESSAGE_BYTES})"
            ));
            let resp = IpcResponse::err("invalid".to_string(), &err);
            let encoded = encode_frame(&resp)?;
            let _ = write_frame_with_timeout(&mut pipe, &encoded, write_timeout).await;
            return Err(err);
        }

        let mut payload = vec![0u8; frame_len];
        tokio::time::timeout(Duration::from_secs(10), pipe.read_exact(&mut payload))
            .await
            .map_err(|_| OptimizerError::Timeout("Timed out reading IPC request body".into()))?
            .map_err(OptimizerError::Io)?;

        let response = match serde_json::from_slice::<IpcRequest>(&payload) {
            Ok(req) => match req.validate() {
                Ok(()) => {
                    let h = Arc::clone(&handler);
                    let cli = client.clone();
                    // Execute handler on blocking threadpool if needed so async pipe I/O stays responsive.
                    tokio::task::spawn_blocking(move || h.handle_request(&cli, req))
                        .await
                        .unwrap_or_else(|e| {
                            IpcResponse::err(
                                "internal".to_string(),
                                &OptimizerError::IpcError(format!("Handler task join error: {e}")),
                            )
                        })
                }
                Err(e) => IpcResponse::err(req.request_id, &e),
            },
            Err(e) => {
                // Preserve the caller's request_id when possible so newer GUIs sending commands
                // unknown to this service receive a clear UnsupportedOperation error rather than
                // a cryptic "Mismatched IPC request_id: got malformed".
                if let Ok(raw) = serde_json::from_slice::<serde_json::Value>(&payload)
                    && let Some(req_id) = raw.get("request_id").and_then(|v| v.as_str())
                {
                    let cmd = raw
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("<unknown>");
                    let err = OptimizerError::UnsupportedOperation {
                        api: format!("ipc:{cmd}"),
                        reason: format!(
                            "Background service v{} does not support command '{cmd}' ({e}). Please upgrade the background service to match the desktop GUI version.",
                            env!("CARGO_PKG_VERSION")
                        ),
                    };
                    IpcResponse::err(req_id.to_string(), &err)
                } else {
                    let err = OptimizerError::Serialization(e);
                    IpcResponse::err("malformed".to_string(), &err)
                }
            }
        };

        let encoded = encode_frame(&response)?;
        write_frame_with_timeout(&mut pipe, &encoded, write_timeout).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::IpcClient;
    use crate::protocol::IpcCommand;
    use serde_json::json;
    use tokio::net::windows::named_pipe::ClientOptions;

    struct EchoHandler;
    impl IpcHandler for EchoHandler {
        fn handle_request(&self, _client: &ClientIdentity, request: IpcRequest) -> IpcResponse {
            IpcResponse::ok(request.request_id, json!({ "pong": true }))
        }
    }

    #[tokio::test]
    async fn enforces_concurrency_cap_and_idle_timeout() {
        let pipe_name = format!(r"\\.\pipe\RustSystemOptimizer_CapTest_{}", std::process::id());
        let server = IpcServer::new(pipe_name.clone())
            .with_max_concurrent_clients(1)
            .with_idle_timeout(Duration::from_millis(250))
            .with_write_timeout(Duration::from_secs(2));
        let (tx, rx) = watch::channel(false);
        let srv = tokio::spawn(async move {
            let _ = server.run(Arc::new(EchoHandler), rx).await;
        });

        tokio::time::sleep(Duration::from_millis(80)).await;

        // Hold the sole allowed slot open without sending anything.
        let holder = ClientOptions::new().open(&pipe_name).expect("first client connects");
        tokio::time::sleep(Duration::from_millis(60)).await;

        // A second concurrent client should be rejected immediately while slot 1 is occupied.
        let second = IpcClient::new(pipe_name.clone(), Duration::from_millis(180));
        let rejected = second.send_command(IpcCommand::Ping, json!(null)).await;
        assert!(rejected.is_err(), "second concurrent client should be rejected at cap=1");

        // After the server's 250ms idle timeout expires, holder is evicted and a fresh client succeeds!
        tokio::time::sleep(Duration::from_millis(320)).await;
        drop(holder);

        let third = IpcClient::new(pipe_name, Duration::from_secs(2));
        let ok = third.send_command(IpcCommand::Ping, json!(null)).await;
        assert!(ok.is_ok(), "client should succeed after idle holder expired: {ok:?}");

        let _ = tx.send(true);
        let _ = srv.await;
    }
}
