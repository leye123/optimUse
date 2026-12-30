//! Async Tokio Windows Named Pipe server with SDDL access control, remote-client rejection,
//! per-connection identity verification, length-capped framing, and clean shutdown.

use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::watch;

use optimizer_common::{OptimizerError, Result};

use crate::protocol::{encode_frame, IpcRequest, IpcResponse, MAX_IPC_MESSAGE_BYTES};
use crate::security::{verify_pipe_client, ClientIdentity};

/// Handler trait implemented by the background Windows Service runtime to process verified requests.
pub trait IpcHandler: Send + Sync + 'static {
    fn handle_request(&self, client: &ClientIdentity, request: IpcRequest) -> IpcResponse;
}

/// Async Named Pipe server managing concurrent verified local GUI clients.
pub struct IpcServer {
    pipe_name: String,
}

impl IpcServer {
    pub fn new(pipe_name: impl Into<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
        }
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

        tracing::info!(pipe = %self.pipe_name, "Secured Named Pipe IPC server listening");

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
                            let h = Arc::clone(&handler);
                            tokio::spawn(async move {
                                if let Err(e) = handle_client_connection(connected_pipe, h).await {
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

async fn handle_client_connection<H: IpcHandler>(
    mut pipe: NamedPipeServer,
    handler: Arc<H>,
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
        let mut len_buf = [0u8; 4];
        match pipe.read_exact(&mut len_buf).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => break,
            Err(e) => return Err(OptimizerError::Io(e)),
        }

        let frame_len = u32::from_le_bytes(len_buf) as usize;
        if frame_len == 0 || frame_len > MAX_IPC_MESSAGE_BYTES {
            let err = OptimizerError::IpcError(format!(
                "Rejected IPC frame of invalid length {frame_len} (max {MAX_IPC_MESSAGE_BYTES})"
            ));
            let resp = IpcResponse::err("invalid".to_string(), &err);
            let encoded = encode_frame(&resp)?;
            let _ = pipe.write_all(&encoded).await;
            let _ = pipe.flush().await;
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
                let err = OptimizerError::Serialization(e);
                IpcResponse::err("malformed".to_string(), &err)
            }
        };

        let encoded = encode_frame(&response)?;
        pipe.write_all(&encoded).await?;
        pipe.flush().await?;
    }

    Ok(())
}
