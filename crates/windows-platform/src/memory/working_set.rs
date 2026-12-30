//! Documented per-process working set trimming via `EmptyWorkingSet` (`K32EmptyWorkingSet`).

use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::{
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
};

use optimizer_common::Result;
use optimizer_core::ProcessIdentity;

use crate::handle::{map_win_error, open_process_verified};

/// Trims as many pages as possible from the target process's working set via `K32EmptyWorkingSet`.
///
/// Requires `PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA`.
/// Fails cleanly with `AccessDenied` or `ProcessNotFound` for protected or exited processes.
pub fn empty_working_set(identity: ProcessIdentity) -> Result<()> {
    let target = format!("pid:{}", identity.pid);
    let handle = open_process_verified(
        identity,
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
    )?;

    // SAFETY: `handle` is verified against PID reuse and holds `PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION`.
    let ok = unsafe { K32EmptyWorkingSet(handle.as_raw()) };
    if !ok.as_bool() {
        return Err(map_win_error(
            "K32EmptyWorkingSet",
            &target,
            windows::core::Error::from_thread(),
        ));
    }

    Ok(())
}
