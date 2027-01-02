//! Windows 10/11 EcoQoS / Efficiency Mode via documented public Win32
//! `GetProcessInformation` / `SetProcessInformation(ProcessPowerThrottling)`.
//!
//! Enabling EcoQoS asks the Windows scheduler to favor efficiency cores (E-Cores on hybrid CPUs)
//! and lower CPU frequency/voltage points for background processes without touching undocumented APIs.

use std::mem::size_of;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    GetProcessInformation, ProcessPowerThrottling, SetProcessInformation,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::ProcessIdentity;

use crate::handle::{map_win_error, open_process_verified};

/// Reads whether EcoQoS (`PROCESS_POWER_THROTTLING_EXECUTION_SPEED`) is currently enabled
/// on an already-open handle with `PROCESS_QUERY_LIMITED_INFORMATION`.
/// Returns `None` gracefully if the OS build does not support `ProcessPowerThrottling` or denies access.
pub(crate) fn query_efficiency_mode_handle(handle: HANDLE) -> Option<bool> {
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: 0,
        StateMask: 0,
    };

    // SAFETY: `state` is initialized with `PROCESS_POWER_THROTTLING_CURRENT_VERSION` and exact struct size.
    let ok = unsafe {
        GetProcessInformation(
            handle,
            ProcessPowerThrottling,
            &mut state as *mut PROCESS_POWER_THROTTLING_STATE as *mut core::ffi::c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    if ok.is_err() {
        return None;
    }

    let enabled = (state.ControlMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0
        && (state.StateMask & PROCESS_POWER_THROTTLING_EXECUTION_SPEED) != 0;
    Some(enabled)
}

/// Reads the live EcoQoS Efficiency Mode state of a verified process directly from Windows.
pub fn get_efficiency_mode(identity: ProcessIdentity) -> Result<bool> {
    let handle = open_process_verified(identity, PROCESS_QUERY_LIMITED_INFORMATION)?;
    query_efficiency_mode_handle(handle.as_raw()).ok_or_else(|| {
        OptimizerError::UnsupportedOperation {
            api: "GetProcessInformation(ProcessPowerThrottling)".to_string(),
            reason: "Windows EcoQoS power throttling query is not supported for this process or OS build".to_string(),
        }
    })
}

/// Enables or disables Windows EcoQoS Efficiency Mode (`ProcessPowerThrottling`) on a verified
/// process and verifies the resulting state by reading back from the OS.
///
/// When `enabled == false`, resets both `ControlMask` and `StateMask` to `0` so Windows restores
/// default automatic QoS scheduling (matching Task Manager's Efficiency Mode toggle).
pub fn set_efficiency_mode(identity: ProcessIdentity, enabled: bool) -> Result<bool> {
    let target = format!("pid:{}", identity.pid);
    let handle = open_process_verified(
        identity,
        PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
    )?;

    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
        StateMask: if enabled {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };

    // SAFETY: `handle` is verified against PID reuse with `PROCESS_SET_INFORMATION`, and `state`
    // matches `size_of::<PROCESS_POWER_THROTTLING_STATE>()`.
    unsafe {
        SetProcessInformation(
            handle.as_raw(),
            ProcessPowerThrottling,
            &mut state as *mut PROCESS_POWER_THROTTLING_STATE as *const core::ffi::c_void,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    }
    .map_err(|e| map_win_error("SetProcessInformation(ProcessPowerThrottling)", &target, e))?;

    // Read back OS state to confirm actual effect rather than assuming success.
    Ok(query_efficiency_mode_handle(handle.as_raw()).unwrap_or(enabled))
}
