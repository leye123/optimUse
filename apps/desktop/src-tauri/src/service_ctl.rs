//! Native Windows UAC-elevated service lifecycle helper invoking the sibling
//! `SystemOptimizerService.exe` binary via documented `ShellExecuteExW` (`"runas"`).
//!
//! Strictly accepts only typed allowlisted service actions — never arbitrary commands or PowerShell.

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use optimizer_common::{OptimizerError, Result};
use optimizer_windows::handle::{map_win_error, OwnedHandle};
use optimizer_windows::process::control::is_current_process_elevated;
use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows::Win32::System::Threading::{
    CreateProcessWithTokenW, GetExitCodeProcess, OpenProcess, OpenProcessToken,
    WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, LOGON_WITH_PROFILE,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetShellWindow, GetWindowThreadProcessId, SW_HIDE, SW_SHOWNORMAL,
};

const SERVICE_EXE_NAME: &str = "SystemOptimizerService.exe";

/// Strict allowlisted Windows Service management actions callable from the Settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceControlAction {
    InstallAndStart,
    Install,
    Start,
    Stop,
    Uninstall,
}

/// Service account selection passed to `SystemOptimizerService.exe install --account ...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceAccountChoice {
    #[default]
    LocalSystem,
    LocalService,
}

impl ServiceAccountChoice {
    fn cli_arg(self) -> &'static str {
        match self {
            Self::LocalSystem => "local-system",
            Self::LocalService => "local-service",
        }
    }
}

/// Resolves the path of our sibling `SystemOptimizerService.exe` executable.
pub fn locate_service_executable() -> Result<PathBuf> {
    if let Ok(curr) = std::env::current_exe()
        && let Some(dir) = curr.parent() {
            let sibling = dir.join(SERVICE_EXE_NAME);
            if sibling.exists() {
                return Ok(sibling);
            }
        }

    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let installed = PathBuf::from(pf)
            .join("RustSystemOptimizer")
            .join(SERVICE_EXE_NAME);
        if installed.exists() {
            return Ok(installed);
        }
    }

    Err(OptimizerError::ServiceError(format!(
        "Cannot locate {SERVICE_EXE_NAME} next to SystemOptimizer.exe or under Program Files\\RustSystemOptimizer"
    )))
}

/// Executes a strict service control action using `ShellExecuteExW` (`"runas"` if not already elevated).
pub fn execute_service_action(
    action: ServiceControlAction,
    account: ServiceAccountChoice,
) -> Result<()> {
    let exe = locate_service_executable()?;
    match action {
        ServiceControlAction::InstallAndStart => {
            run_service_helper(&exe, &format!("install --account {}", account.cli_arg()))?;
            run_service_helper(&exe, "start")?;
        }
        ServiceControlAction::Install => {
            run_service_helper(&exe, &format!("install --account {}", account.cli_arg()))?;
        }
        ServiceControlAction::Start => {
            run_service_helper(&exe, "start")?;
        }
        ServiceControlAction::Stop => {
            run_service_helper(&exe, "stop")?;
        }
        ServiceControlAction::Uninstall => {
            run_service_helper(&exe, "uninstall")?;
        }
    }
    Ok(())
}

fn run_service_helper(exe: &Path, params: &str) -> Result<()> {
    let verb = if is_current_process_elevated() {
        "open"
    } else {
        "runas"
    };

    let verb_w = to_wide_null(verb);
    let file_w = to_wide_null(&exe.to_string_lossy());
    let params_w = to_wide_null(params);

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    // SAFETY: All wide string buffers live across the synchronous `ShellExecuteExW` call
    // and `cbSize` is initialized to the exact struct size.
    if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
        let win32_code = (err.code().0 as u32) & 0xFFFF;
        if win32_code == ERROR_CANCELLED.0 {
            return Err(OptimizerError::AccessDenied {
                target: "Windows Service Control Manager".to_string(),
                detail: "Administrator elevation (UAC) was cancelled by user".to_string(),
            });
        }
        return Err(map_win_error("ShellExecuteExW(service_ctl)", params, err));
    }

    let Some(proc_handle) = OwnedHandle::from_raw(info.hProcess) else {
        return Err(OptimizerError::ServiceError(
            "Service helper process did not return a waitable handle".to_string(),
        ));
    };

    // SAFETY: `proc_handle` is a valid owned process handle returned by `ShellExecuteExW`.
    let wait = unsafe { WaitForSingleObject(proc_handle.as_raw(), 25_000) };
    if wait == WAIT_TIMEOUT {
        return Err(OptimizerError::Timeout(format!(
            "Service control command '{params}' timed out after 25s"
        )));
    }
    if wait != WAIT_OBJECT_0 {
        return Err(OptimizerError::ServiceError(format!(
            "Unexpected wait status {:?} running '{params}'",
            wait
        )));
    }

    let mut exit_code: u32 = 0;
    // SAFETY: `proc_handle` is valid and the process has exited.
    unsafe { GetExitCodeProcess(proc_handle.as_raw(), &mut exit_code) }
        .map_err(|e| map_win_error("GetExitCodeProcess", params, e))?;

    if exit_code != 0 {
        return Err(OptimizerError::ServiceError(format!(
            "SystemOptimizerService.exe '{params}' exited with code {exit_code}"
        )));
    }

    Ok(())
}

/// Relaunches the currently running `SystemOptimizer.exe` desktop GUI with Windows UAC elevation
/// (`"runas"`), passing `--wait-prev` so the new elevated instance waits cleanly for this instance
/// to release its single-instance lock before showing its window.
pub fn relaunch_gui_as_admin() -> Result<()> {
    let exe = std::env::current_exe().map_err(|e| {
        OptimizerError::ServiceError(format!("Unable to resolve current GUI executable path: {e}"))
    })?;

    let verb_w = to_wide_null("runas");
    let file_w = to_wide_null(&exe.to_string_lossy());
    let params_w = to_wide_null("--wait-prev");

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // SAFETY: All wide string buffers live across the synchronous `ShellExecuteExW` call
    // and `cbSize` matches `size_of::<SHELLEXECUTEINFOW>()`.
    if let Err(err) = unsafe { ShellExecuteExW(&mut info) } {
        let win32_code = (err.code().0 as u32) & 0xFFFF;
        if win32_code == ERROR_CANCELLED.0 {
            return Err(OptimizerError::AccessDenied {
                target: "SystemOptimizer.exe".to_string(),
                detail: "Administrator elevation (UAC) was cancelled by user".to_string(),
            });
        }
        return Err(map_win_error("ShellExecuteExW(relaunch_admin)", "gui", err));
    }

    Ok(())
}

/// De-elevates an elevated GUI process (e.g., launched from an elevated NSIS silent installer)
/// back to the interactive desktop Explorer shell's standard user token using the documented
/// `GetShellWindow` + `DuplicateTokenEx` + `CreateProcessWithTokenW` pattern.
///
/// Returns `Ok(true)` if the de-elevated child instance was launched cleanly (caller should exit),
/// or `Ok(false)` if no de-elevation was needed or desktop shell was unavailable.
pub fn try_relaunch_self_deelevated(forward_args: &[String]) -> Result<bool> {
    if !is_current_process_elevated() {
        return Ok(false);
    }

    // SAFETY: `GetShellWindow` queries the interactive desktop shell window handle (`explorer.exe`).
    let shell_hwnd = unsafe { GetShellWindow() };
    if shell_hwnd.0.is_null() {
        return Ok(false);
    }

    let mut shell_pid: u32 = 0;
    // SAFETY: Valid HWND + output stack pointer.
    unsafe { GetWindowThreadProcessId(shell_hwnd, Some(&mut shell_pid)) };
    if shell_pid == 0 {
        return Ok(false);
    }

    // SAFETY: Open Explorer with minimal query rights, immediately wrapped in `OwnedHandle`.
    let shell_proc_raw =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
            .map_err(|e| map_win_error("OpenProcess(explorer)", "deelevate", e))?;
    let Some(shell_proc) = OwnedHandle::from_raw(shell_proc_raw) else {
        return Ok(false);
    };

    let mut raw_shell_token = HANDLE::default();
    // SAFETY: Valid process handle; resulting token wrapped in `OwnedHandle`.
    unsafe { OpenProcessToken(shell_proc.as_raw(), TOKEN_DUPLICATE, &mut raw_shell_token) }
        .map_err(|e| map_win_error("OpenProcessToken(explorer)", "deelevate", e))?;
    let Some(shell_token) = OwnedHandle::from_raw(raw_shell_token) else {
        return Ok(false);
    };

    let mut raw_primary = HANDLE::default();
    let desired_access = TOKEN_ASSIGN_PRIMARY
        | TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    // SAFETY: Valid source token handle; duplicated primary token immediately wrapped in `OwnedHandle`.
    unsafe {
        DuplicateTokenEx(
            shell_token.as_raw(),
            desired_access,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut raw_primary,
        )
    }
    .map_err(|e| map_win_error("DuplicateTokenEx(explorer)", "deelevate", e))?;
    let Some(primary_token) = OwnedHandle::from_raw(raw_primary) else {
        return Ok(false);
    };

    let exe = std::env::current_exe().map_err(|e| {
        OptimizerError::ServiceError(format!("Unable to resolve current GUI executable path: {e}"))
    })?;
    let exe_str = exe.to_string_lossy();
    let working_dir = exe
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut cmdline = format!("\"{exe_str}\"");
    for arg in forward_args {
        if !arg.is_empty() && !arg.contains('\0') {
            cmdline.push(' ');
            cmdline.push_str(arg);
        }
    }

    let exe_w = to_wide_null(&exe_str);
    let mut cmd_w = to_wide_null(&cmdline);
    let dir_w = (!working_dir.is_empty()).then(|| to_wide_null(&working_dir));

    let si = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    // SAFETY: All wide string buffers and `STARTUPINFOW` remain valid across the synchronous
    // `CreateProcessWithTokenW` call; returned handles are closed immediately via `OwnedHandle`.
    unsafe {
        CreateProcessWithTokenW(
            primary_token.as_raw(),
            LOGON_WITH_PROFILE,
            PCWSTR(exe_w.as_ptr()),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            CREATE_UNICODE_ENVIRONMENT,
            None,
            dir_w
                .as_ref()
                .map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            &si,
            &mut pi,
        )
    }
    .map_err(|e| map_win_error("CreateProcessWithTokenW", "deelevate", e))?;

    let _proc_guard = OwnedHandle::from_raw(pi.hProcess);
    let _thread_guard = OwnedHandle::from_raw(pi.hThread);
    Ok(true)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
