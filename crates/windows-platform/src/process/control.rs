//! Process lifecycle control (terminate, suspend/resume threads via documented Win32 APIs,
//! open containing folder, foreground window lookup, and current token elevation check).

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, OpenThread, ResumeThread, SuspendThread, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, THREAD_SUSPEND_RESUME,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_SHOWNORMAL,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::ProcessIdentity;

use crate::handle::{map_win_error, open_process_verified, OwnedHandle};

/// Terminates a verified non-critical process using `TerminateProcess`.
pub fn terminate_process(identity: ProcessIdentity) -> Result<()> {
    let target = format!("pid:{}", identity.pid);
    let handle = open_process_verified(
        identity,
        PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
    )?;

    // SAFETY: `handle` is verified against PID reuse and opened with PROCESS_TERMINATE.
    unsafe { TerminateProcess(handle.as_raw(), 1) }
        .map_err(|e| map_win_error("TerminateProcess", &target, e))
}

/// Suspends all accessible threads belonging to the verified target process using
/// documented Toolhelp32 + `SuspendThread` APIs (no undocumented NtSuspendProcess).
pub fn suspend_process(identity: ProcessIdentity) -> Result<()> {
    toggle_process_threads(identity, true)
}

/// Resumes all accessible threads belonging to the verified target process using
/// documented Toolhelp32 + `ResumeThread` APIs.
pub fn resume_process(identity: ProcessIdentity) -> Result<()> {
    toggle_process_threads(identity, false)
}

fn toggle_process_threads(identity: ProcessIdentity, suspend: bool) -> Result<()> {
    // Verify process still exists and PID wasn't reused before enumerating threads.
    let _proc_guard = open_process_verified(identity, PROCESS_QUERY_LIMITED_INFORMATION)?;

    if identity.pid == std::process::id() {
        return Err(OptimizerError::ProtectedProcess {
            name: "self".to_string(),
            reason: "Cannot suspend or resume own process".to_string(),
        });
    }

    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPTHREAD` returns an owned handle.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }
        .map_err(|e| map_win_error("CreateToolhelp32Snapshot(THREAD)", "system", e))?;
    let snapshot = OwnedHandle::from_raw(raw_snap).ok_or_else(|| OptimizerError::Win32Error {
        api: "CreateToolhelp32Snapshot(THREAD)",
        code: 0,
        message: "Returned invalid thread snapshot handle".to_string(),
    })?;

    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };

    // SAFETY: Valid snapshot handle and initialized `dwSize`.
    if unsafe { Thread32First(snapshot.as_raw(), &mut entry) }.is_err() {
        return Err(OptimizerError::ProcessNotFound { pid: identity.pid });
    }

    let mut affected = 0usize;
    let mut last_err: Option<OptimizerError> = None;

    loop {
        if entry.th32OwnerProcessID == identity.pid {
            // SAFETY: Opens thread with THREAD_SUSPEND_RESUME, immediately wrapped in `OwnedHandle`.
            match unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) } {
                Ok(raw_thread) => {
                    if let Some(th) = OwnedHandle::from_raw(raw_thread) {
                        // SAFETY: Valid thread handle with THREAD_SUSPEND_RESUME.
                        let res = unsafe {
                            if suspend {
                                SuspendThread(th.as_raw())
                            } else {
                                ResumeThread(th.as_raw())
                            }
                        };
                        if res != u32::MAX {
                            affected += 1;
                        } else {
                            last_err = Some(map_win_error(
                                if suspend { "SuspendThread" } else { "ResumeThread" },
                                &format!("tid:{}", entry.th32ThreadID),
                                windows::core::Error::from_thread(),
                            ));
                        }
                    }
                }
                Err(e) => {
                    last_err = Some(map_win_error(
                        "OpenThread",
                        &format!("tid:{}", entry.th32ThreadID),
                        e,
                    ));
                }
            }
        }

        // SAFETY: Valid snapshot handle.
        if unsafe { Thread32Next(snapshot.as_raw(), &mut entry) }.is_err() {
            break;
        }
    }

    if affected == 0 {
        if let Some(err) = last_err {
            return Err(err);
        }
        return Err(OptimizerError::ProcessNotFound { pid: identity.pid });
    }

    Ok(())
}

/// Opens Windows File Explorer selecting the given executable path via `ShellExecuteW`.
pub fn open_process_folder(exe_path: &str) -> Result<()> {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('"') {
        return Err(OptimizerError::InvalidArgument(
            "Invalid executable path".to_string(),
        ));
    }
    if !Path::new(trimmed).exists() {
        return Err(OptimizerError::InvalidArgument(format!(
            "Executable path does not exist: {trimmed}"
        )));
    }

    let verb = to_wide_null("open");
    let file = to_wide_null("explorer.exe");
    let params = to_wide_null(&format!("/select,\"{trimmed}\""));

    // SAFETY: All wide strings are null-terminated and live across the synchronous `ShellExecuteW` call.
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };

    if (res.0 as isize) <= 32 {
        return Err(OptimizerError::Win32Error {
            api: "ShellExecuteW",
            code: res.0 as u32,
            message: "Failed to open process folder in Windows Explorer".to_string(),
        });
    }

    Ok(())
}

/// Returns the PID owning the current foreground desktop window, or `None` in Session 0 / no window.
pub fn get_foreground_pid() -> Option<u32> {
    // SAFETY: `GetForegroundWindow` returns null HWND when running in non-interactive Session 0.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is non-null; `pid` is a valid stack mutable u32.
    let _ = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// Returns true if the current process runs with an elevated (Administrator) Windows token.
pub fn is_current_process_elevated() -> bool {
    let mut raw_token = HANDLE::default();
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle that requires no closing;
    // `raw_token` is wrapped in `OwnedHandle`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.is_err() {
        return false;
    }
    let Some(token) = OwnedHandle::from_raw(raw_token) else {
        return false;
    };

    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: Output pointer and size match `TOKEN_ELEVATION`.
    if unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenElevation,
            Some(&mut elevation as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    }
    .is_ok()
    {
        elevation.TokenIsElevated != 0
    } else {
        false
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
