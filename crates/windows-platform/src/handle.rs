//! RAII wrappers for Windows kernel handles and LocalAlloc memory, plus error mapping
//! and PID-reuse-safe process opening helpers.

use windows::core::Error as WinError;
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE, HLOCAL,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_QUERY_LIMITED_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::ProcessIdentity;

/// Difference between Windows FILETIME epoch (1601-01-01) and Unix epoch (1970-01-01)
/// in 100-nanosecond intervals.
pub const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;

/// RAII wrapper around a Win32 `HANDLE` guaranteeing `CloseHandle` is called on drop.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel handles are opaque process-wide tokens safe to move across threads.
unsafe impl Send for OwnedHandle {}
// SAFETY: Read-only access to the handle value itself is thread-safe; OS calls synchronize internally.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    /// Wraps a raw handle if valid (non-null and not `INVALID_HANDLE_VALUE`).
    pub fn from_raw(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() {
            None
        } else {
            Some(Self(handle))
        }
    }

    /// Returns the underlying raw `HANDLE` for FFI calls.
    #[inline]
    pub fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was validated as a live owned kernel handle on construction
            // and is closed exactly once on drop.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// RAII guard for heap pointers allocated by Windows APIs requiring `LocalFree`
/// (such as `PowerGetActiveScheme` or `ConvertStringSecurityDescriptorToSecurityDescriptorW`).
pub struct LocalAllocGuard<T>(*mut T);

impl<T> LocalAllocGuard<T> {
    /// Wraps a non-null `LocalAlloc`-owned pointer.
    ///
    /// # Safety
    /// Caller must ensure `ptr` was allocated by Windows `LocalAlloc` and is not freed elsewhere.
    pub unsafe fn new(ptr: *mut T) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    #[inline]
    pub fn as_ptr(&self) -> *const T {
        self.0 as *const T
    }
}

impl<T> Drop for LocalAllocGuard<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pointer was validated non-null and owned by this guard via LocalAlloc.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 as *mut core::ffi::c_void)));
            }
        }
    }
}

/// Converts a `FILETIME` struct into a single 64-bit count of 100-nanosecond intervals.
#[inline]
pub fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// Converts a Windows `FILETIME` timestamp (UTC) into Unix milliseconds.
pub fn filetime_to_unix_ms(ft_100ns: u64) -> Option<i64> {
    if ft_100ns < WINDOWS_TO_UNIX_EPOCH_100NS {
        return None;
    }
    Some(((ft_100ns - WINDOWS_TO_UNIX_EPOCH_100NS) / 10_000) as i64)
}

/// Maps a `windows::core::Error` into our structured `OptimizerError`.
pub fn map_win_error(api: &'static str, target: &str, err: WinError) -> OptimizerError {
    let raw_code = err.code().0 as u32;
    let win32_code = raw_code & 0xFFFF;
    if win32_code == ERROR_ACCESS_DENIED.0 {
        OptimizerError::AccessDenied {
            target: target.to_string(),
            detail: format!("{api}: {}", err.message()),
        }
    } else if win32_code == ERROR_INVALID_PARAMETER.0 && target.starts_with("pid:") {
        let pid = target
            .strip_prefix("pid:")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        OptimizerError::ProcessNotFound { pid }
    } else {
        OptimizerError::Win32Error {
            api,
            code: raw_code,
            message: err.message(),
        }
    }
}

/// Opens a target process with `desired_access` and verifies that its OS creation timestamp
/// matches `identity.creation_time_100ns` (when non-zero) to defeat PID reuse races.
pub fn open_process_verified(
    identity: ProcessIdentity,
    desired_access: PROCESS_ACCESS_RIGHTS,
) -> Result<OwnedHandle> {
    let access = if identity.creation_time_100ns != 0 {
        desired_access | PROCESS_QUERY_LIMITED_INFORMATION
    } else {
        desired_access
    };

    let target = format!("pid:{}", identity.pid);
    // SAFETY: `OpenProcess` takes plain POD arguments and returns a kernel HANDLE wrapped in `OwnedHandle`.
    let raw = unsafe { OpenProcess(access, false, identity.pid) }
        .map_err(|e| map_win_error("OpenProcess", &target, e))?;

    let handle = OwnedHandle::from_raw(raw).ok_or(OptimizerError::ProcessNotFound {
        pid: identity.pid,
    })?;

    if identity.creation_time_100ns != 0 {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `handle` is a valid process handle with PROCESS_QUERY_LIMITED_INFORMATION,
        // and all output pointers reference valid stack variables.
        let ok = unsafe {
            GetProcessTimes(
                handle.as_raw(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            )
        };
        if ok.is_ok() {
            let actual_creation = filetime_to_u64(creation);
            if actual_creation != 0 && actual_creation != identity.creation_time_100ns {
                return Err(OptimizerError::ProcessNotFound { pid: identity.pid });
            }
        }
    }

    Ok(handle)
}
