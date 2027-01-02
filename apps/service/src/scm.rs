//! Windows Service Control Manager (SCM) lifecycle operations:
//! install, uninstall, start, stop, status query, and crash failure-recovery configuration.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use optimizer_common::{OptimizerError, Result};
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceErrorControl, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceType,
};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

/// Internal Windows SCM service name.
pub const SERVICE_NAME: &str = "RustSystemOptimizerService";

/// Friendly service display name shown in `services.msc`.
pub const SERVICE_DISPLAY_NAME: &str = "Rust System Optimizer Background Service";

/// Detailed description registered in SCM.
pub const SERVICE_DESCRIPTION: &str =
    "Manages automated process priority, CPU Sets, dynamic CPU load balancing, performance modes, \
     and safe working set memory management for Rust System Optimizer.";

/// Service account selection adhering to least-privilege principles (Section 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAccountMode {
    /// `NT AUTHORITY\LocalService` — least privilege; sufficient for monitoring & user-scoped rules,
    /// but cannot adjust elevated/cross-session processes.
    LocalService,
    /// `NT AUTHORITY\LocalSystem` — required when managing elevated or cross-session user processes
    /// and global Windows power plans from Session 0.
    LocalSystem,
}

impl ServiceAccountMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "local-service" | "localservice" => Self::LocalService,
            _ => Self::LocalSystem,
        }
    }

    fn account_name(self) -> Option<OsString> {
        match self {
            Self::LocalService => Some(OsString::from(r"NT AUTHORITY\LocalService")),
            // `None` in SCM CreateService defaults to LocalSystem.
            Self::LocalSystem => None,
        }
    }
}

/// Summary of the Windows SCM registration and live service state.
#[derive(Debug, Clone)]
pub struct ScmStatus {
    pub installed: bool,
    pub running: bool,
    pub state_label: String,
}

/// Installs `SystemOptimizerService.exe` into the Windows Service Control Manager
/// with automatic failure-recovery restarts (5s -> 15s -> 30s).
pub fn install_service(
    executable_path: Option<PathBuf>,
    account: ServiceAccountMode,
    auto_start: bool,
) -> Result<()> {
    let exe = match executable_path {
        Some(p) => p,
        None => std::env::current_exe().map_err(|e| {
            OptimizerError::ServiceError(format!("Failed resolving current executable path: {e}"))
        })?,
    };

    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| {
        OptimizerError::ServiceError(format!(
            "Failed to open Windows Service Control Manager (Administrator privileges required): {e}"
        ))
    })?;

    let start_type = if auto_start {
        ServiceStartType::AutoStart
    } else {
        ServiceStartType::OnDemand
    };

    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("--service")],
        dependencies: vec![],
        account_name: account.account_name(),
        account_password: None,
    };

    let service = manager
        .create_service(
            &info,
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .map_err(|e| OptimizerError::ServiceError(format!("Failed to install service: {e}")))?;

    let _ = service.set_description(SERVICE_DESCRIPTION);

    // Configure automatic crash recovery actions (Section 9).
    let failure_actions = ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86_400)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(5),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(15),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(30),
            },
        ]),
    };

    if let Err(e) = service.update_failure_actions(failure_actions) {
        tracing::warn!(error = %e, "Failed configuring service failure recovery actions");
    }
    let _ = service.set_failure_actions_on_non_crash_failures(true);

    Ok(())
}

/// Stops (if running) and deletes the Windows service from SCM.
pub fn uninstall_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| OptimizerError::ServiceError(format!("Open SCM failed: {e}")))?;

    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .map_err(|e| OptimizerError::ServiceError(format!("Open service failed: {e}")))?;

    if let Ok(status) = service.query_status()
        && status.current_state != ServiceState::Stopped {
            let _ = service.stop();
            // Wait up to 10 seconds for clean stop.
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(500));
                if let Ok(st) = service.query_status()
                    && st.current_state == ServiceState::Stopped {
                        break;
                    }
            }
        }

    service
        .delete()
        .map_err(|e| OptimizerError::ServiceError(format!("Delete service failed: {e}")))?;
    Ok(())
}

/// Starts the installed Windows service via SCM and waits up to 10 seconds for `Running` state.
pub fn start_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| OptimizerError::ServiceError(format!("Open SCM failed: {e}")))?;
    let service = manager
        .open_service(SERVICE_NAME, ServiceAccess::START | ServiceAccess::QUERY_STATUS)
        .map_err(|e| OptimizerError::ServiceError(format!("Open service failed: {e}")))?;

    if let Ok(st) = service.query_status()
        && st.current_state == ServiceState::Running
    {
        return Ok(());
    }

    service
        .start(&[] as &[OsString])
        .map_err(|e| OptimizerError::ServiceError(format!("Start service failed: {e}")))?;

    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(st) = service.query_status() {
            if st.current_state == ServiceState::Running {
                return Ok(());
            }
            if st.current_state == ServiceState::Stopped {
                return Err(OptimizerError::ServiceError(
                    "Service transitioned back to Stopped immediately after start".to_string(),
                ));
            }
        }
    }

    Ok(())
}

/// Stops the running Windows service via SCM and waits up to 10 seconds for `Stopped` state.
pub fn stop_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| OptimizerError::ServiceError(format!("Open SCM failed: {e}")))?;
    let service = manager
        .open_service(SERVICE_NAME, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)
        .map_err(|e| OptimizerError::ServiceError(format!("Open service failed: {e}")))?;

    if let Ok(st) = service.query_status()
        && st.current_state == ServiceState::Stopped
    {
        return Ok(());
    }

    service
        .stop()
        .map_err(|e| OptimizerError::ServiceError(format!("Stop service failed: {e}")))?;

    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(st) = service.query_status()
            && st.current_state == ServiceState::Stopped
        {
            return Ok(());
        }
    }

    Err(OptimizerError::Timeout(
        "Timed out waiting for RustSystemOptimizerService to reach Stopped state".to_string(),
    ))
}

/// Queries whether the service is installed and currently running (works without admin rights).
pub fn query_service_status() -> ScmStatus {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
    else {
        return ScmStatus {
            installed: false,
            running: false,
            state_label: "scm_unavailable".to_string(),
        };
    };

    let Ok(service) = manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) else {
        return ScmStatus {
            installed: false,
            running: false,
            state_label: "not_installed".to_string(),
        };
    };

    match service.query_status() {
        Ok(status) => {
            let running = status.current_state == ServiceState::Running;
            ScmStatus {
                installed: true,
                running,
                state_label: format!("{:?}", status.current_state),
            }
        }
        Err(_) => ScmStatus {
            installed: true,
            running: false,
            state_label: "unknown".to_string(),
        },
    }
}
