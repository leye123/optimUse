//! Windows Service Control Dispatcher entry point handling Stop, Shutdown, and SessionChange.

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use optimizer_common::{init_logging, AppConfig, AppPaths};
use tokio::sync::{mpsc, watch};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
    ServiceType, SessionChangeReason,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::{define_windows_service, service_dispatcher};

use crate::runtime::ServiceRuntime;
use crate::scm::SERVICE_NAME;

define_windows_service!(ffi_service_main, windows_service_main);

/// Starts the Windows Service Control Dispatcher (called when launched by Windows SCM).
pub fn run_windows_service() -> windows_service::Result<()> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

fn windows_service_main(_arguments: Vec<OsString>) {
    if let Err(err) = run_service_body() {
        tracing::error!(error = %err, "Windows service main exited with error");
    }
}

fn run_service_body() -> anyhow::Result<()> {
    let paths = AppPaths::for_service();
    let _ = paths.ensure_dirs();
    let cfg = AppConfig::load_from_file(&paths.config_file).unwrap_or_default();
    let _log_guard = init_logging("service", &paths.log_dir, &cfg.log_level)?;
    optimizer_common::install_panic_hook("service");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (session_tx, mut session_rx) = mpsc::unbounded_channel::<(u32, SessionChangeReason)>();

    let event_handler = move |control_event| -> ServiceControlHandlerResult {
        match control_event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                tracing::info!(event = ?control_event, "Received SCM stop/shutdown signal");
                let _ = shutdown_tx.send(true);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::SessionChange(param) => {
                tracing::info!(
                    session_id = param.notification.session_id,
                    reason = ?param.reason,
                    "Windows user session state changed"
                );
                let _ = session_tx.send((param.notification.session_id, param.reason));
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };

    let status_handle = service_control_handler::register(SERVICE_NAME, event_handler)?;

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::StartPending,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 1,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    })?;

    let runtime = ServiceRuntime::initialize(paths, None)?;

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP
            | ServiceControlAccept::SHUTDOWN
            | ServiceControlAccept::SESSION_CHANGE,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    let tokio_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .thread_name("rso-service")
        .build()?;

    let rt_sessions = Arc::clone(&runtime);
    let mut rx_session_shutdown = shutdown_rx.clone();
    tokio_rt.spawn(async move {
        loop {
            tokio::select! {
                _ = rx_session_shutdown.changed() => {
                    if *rx_session_shutdown.borrow() {
                        break;
                    }
                }
                maybe_ev = session_rx.recv() => {
                    let Some((session_id, reason)) = maybe_ev else {
                        break;
                    };
                    let clears_foreground = matches!(
                        reason,
                        SessionChangeReason::SessionLogoff
                            | SessionChangeReason::SessionLock
                            | SessionChangeReason::ConsoleDisconnect
                            | SessionChangeReason::RemoteDisconnect
                    );
                    rt_sessions.on_session_change(session_id, clears_foreground, &format!("{reason:?}"));
                }
            }
        }
    });

    let run_res = tokio_rt.block_on(runtime.run_until_shutdown(shutdown_rx));

    let exit_code = match run_res {
        Ok(()) => ServiceExitCode::Win32(0),
        Err(ref e) => {
            tracing::error!(error = %e, "Service runtime terminated with error");
            ServiceExitCode::ServiceSpecific(1)
        }
    };

    status_handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Stopped,
        controls_accepted: ServiceControlAccept::empty(),
        exit_code,
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    })?;

    Ok(())
}
