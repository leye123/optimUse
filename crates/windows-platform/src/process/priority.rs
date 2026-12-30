//! Process priority reading and setting via `GetPriorityClass` and `SetPriorityClass`,
//! with mandatory OS read-back verification after every mutation.

use windows::Win32::System::Threading::{
    GetPriorityClass, SetPriorityClass, PROCESS_CREATION_FLAGS, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{PriorityClass, ProcessIdentity};

use crate::handle::{map_win_error, open_process_verified};

/// Reads the live OS priority class of a process instance.
pub fn get_priority(identity: ProcessIdentity) -> Result<PriorityClass> {
    let handle = open_process_verified(identity, PROCESS_QUERY_LIMITED_INFORMATION)?;
    // SAFETY: `handle` is an owned valid process handle with query access.
    let raw = unsafe { GetPriorityClass(handle.as_raw()) };
    if raw == 0 {
        return Err(map_win_error(
            "GetPriorityClass",
            &format!("pid:{}", identity.pid),
            windows::core::Error::from_thread(),
        ));
    }

    PriorityClass::from_win32_raw(raw).ok_or_else(|| OptimizerError::Win32Error {
        api: "GetPriorityClass",
        code: raw,
        message: format!("Unrecognized priority class bitmask: {raw:#010X}"),
    })
}

/// Sets the priority class of a process and immediately re-reads OS state to verify.
///
/// Note: Windows silently downgrades `REALTIME_PRIORITY_CLASS` to `HIGH_PRIORITY_CLASS`
/// when the caller lacks `SeIncreaseBasePriorityPrivilege`. Returning the verified
/// read-back value guarantees callers and UI never display a falsely claimed priority.
pub fn set_priority(
    identity: ProcessIdentity,
    priority: PriorityClass,
) -> Result<PriorityClass> {
    let handle = open_process_verified(
        identity,
        PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
    )?;

    let target = format!("pid:{}", identity.pid);
    // SAFETY: `handle` is a verified process handle with PROCESS_SET_INFORMATION.
    unsafe {
        SetPriorityClass(handle.as_raw(), PROCESS_CREATION_FLAGS(priority.to_win32_raw()))
    }
    .map_err(|e| map_win_error("SetPriorityClass", &target, e))?;

    // Mandatory read-back verification from Windows (Section 4.1).
    // SAFETY: `handle` also holds PROCESS_QUERY_LIMITED_INFORMATION.
    let verified_raw = unsafe { GetPriorityClass(handle.as_raw()) };
    if verified_raw == 0 {
        return Err(map_win_error(
            "GetPriorityClass(verify)",
            &target,
            windows::core::Error::from_thread(),
        ));
    }

    PriorityClass::from_win32_raw(verified_raw).ok_or_else(|| OptimizerError::Win32Error {
        api: "GetPriorityClass(verify)",
        code: verified_raw,
        message: format!("Unrecognized verified priority class: {verified_raw:#010X}"),
    })
}
