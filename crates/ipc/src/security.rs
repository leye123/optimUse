//! Windows Named Pipe DACL (SDDL) construction and per-connection client identity verification.

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

use optimizer_common::{OptimizerError, Result};
use optimizer_windows::handle::{map_win_error, LocalAllocGuard, OwnedHandle};
use optimizer_windows::process::enumerate::sid_to_string;

/// Protected SDDL granting:
/// - `SY` (LocalSystem): Generic All
/// - `BA` (Built-in Administrators): Generic All
/// - `IU` (Interactive Local Users): Generic Read + Write
///
/// Explicitly excludes Everyone (`WD`), Anonymous (`AN`), and Network (`NU`).
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";

/// Verified OS identity of a connected Named Pipe client.
#[derive(Debug, Clone)]
pub struct ClientIdentity {
    pub pid: u32,
    pub session_id: u32,
    pub username: Option<String>,
    pub user_sid: Option<String>,
    pub is_elevated: bool,
    pub exe_path: Option<String>,
}

fn paths_equal_windows(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Checks whether a connected IPC client executable matches the trusted sibling desktop binary
/// (`SystemOptimizer.exe`) co-located with the service or installed under Program Files.
pub fn is_trusted_desktop_client(client: &ClientIdentity, service_exe_dir: Option<&Path>) -> bool {
    let Some(ref raw_client_path) = client.exe_path else {
        return false;
    };
    let client_path = Path::new(raw_client_path);
    let Some(file_name) = client_path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !file_name.eq_ignore_ascii_case("SystemOptimizer.exe") {
        return false;
    }

    let Ok(canon_client) = std::fs::canonicalize(client_path) else {
        return false;
    };

    // 1. Sibling of SystemOptimizerService.exe
    if let Some(dir) = service_exe_dir {
        let expected = dir.join("SystemOptimizer.exe");
        if let Ok(canon_expected) = std::fs::canonicalize(expected)
            && paths_equal_windows(&canon_client, &canon_expected)
        {
            return true;
        }
    }

    // 2. Installed Program Files location
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let installed = Path::new(&pf)
            .join("RustSystemOptimizer")
            .join("SystemOptimizer.exe");
        if let Ok(canon_installed) = std::fs::canonicalize(installed)
            && paths_equal_windows(&canon_client, &canon_installed)
        {
            return true;
        }
    }

    false
}

/// Owned Windows `SECURITY_DESCRIPTOR` + `SECURITY_ATTRIBUTES` wrapper for Named Pipe creation.
pub struct PipeSecurityAttributes {
    _sd_guard: LocalAllocGuard<core::ffi::c_void>,
    attrs: SECURITY_ATTRIBUTES,
}

impl PipeSecurityAttributes {
    /// Builds a restricted DACL security descriptor from `PIPE_SDDL`.
    pub fn build_restricted() -> Result<Self> {
        let wide: Vec<u16> = OsStr::new(PIPE_SDDL)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: `wide` is null-terminated; Windows allocates `sd.0` via `LocalAlloc`
        // which we immediately transfer into `LocalAllocGuard`.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(wide.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .map_err(|e| {
            map_win_error(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
                "ipc_pipe",
                e,
            )
        })?;

        // SAFETY: `sd.0` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW` via LocalAlloc.
        let guard = unsafe { LocalAllocGuard::new(sd.0) }.ok_or_else(|| {
            OptimizerError::IpcError("Null security descriptor returned".to_string())
        })?;

        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };

        Ok(Self {
            _sd_guard: guard,
            attrs,
        })
    }

    /// Returns a mutable pointer to `SECURITY_ATTRIBUTES` valid for the lifetime of `self`.
    pub fn as_mut_ptr(&mut self) -> *mut core::ffi::c_void {
        &mut self.attrs as *mut SECURITY_ATTRIBUTES as *mut core::ffi::c_void
    }
}

/// Verifies the connecting Named Pipe client's PID, Session ID, Windows account, and elevation.
pub fn verify_pipe_client(pipe_raw_handle: isize) -> Result<ClientIdentity> {
    let mut client_pid: u32 = 0;
    let handle = HANDLE(pipe_raw_handle as *mut core::ffi::c_void);

    // SAFETY: `handle` is an active connected Named Pipe server handle.
    unsafe { GetNamedPipeClientProcessId(handle, &mut client_pid) }
        .map_err(|e| map_win_error("GetNamedPipeClientProcessId", "ipc_client", e))?;

    if client_pid == 0 {
        return Err(OptimizerError::AccessDenied {
            target: "ipc_client".to_string(),
            detail: "Unable to resolve connected client PID".to_string(),
        });
    }

    let mut session_id: u32 = 0;
    // SAFETY: `ProcessIdToSessionId` writes to a valid stack `u32`.
    let _ = unsafe { ProcessIdToSessionId(client_pid, &mut session_id) };

    // Open client process with least-privilege query access to inspect username & elevation.
    // SAFETY: Handle is wrapped immediately in `OwnedHandle`.
    let raw_proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, client_pid) }
        .map_err(|e| map_win_error("OpenProcess(ipc_client)", &format!("pid:{client_pid}"), e))?;
    let proc_handle = OwnedHandle::from_raw(raw_proc).ok_or(OptimizerError::AccessDenied {
        target: format!("pid:{client_pid}"),
        detail: "Invalid handle opening IPC client process".to_string(),
    })?;

    // Inspect executable path, SID, username, and token elevation via Win32.
    let (username, user_sid, is_elevated, exe_path) = inspect_client_process(proc_handle.as_raw());

    Ok(ClientIdentity {
        pid: client_pid,
        session_id,
        username,
        user_sid,
        is_elevated,
        exe_path,
    })
}

fn inspect_client_process(
    handle: HANDLE,
) -> (Option<String>, Option<String>, bool, Option<String>) {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::core::PWSTR;
    use windows::Win32::Security::{
        GetTokenInformation, LookupAccountSidW, TokenElevation, TokenUser, SID_NAME_USE,
        TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{
        OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    };

    let mut path_buf = vec![0u16; 512];
    let mut path_len = path_buf.len() as u32;
    // SAFETY: Buffer size matches `path_len`.
    let exe_path = if unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path_buf.as_mut_ptr()),
            &mut path_len,
        )
    }
    .is_ok()
    {
        Some(
            OsString::from_wide(&path_buf[..path_len as usize])
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        None
    };

    let mut raw_token = HANDLE::default();
    // SAFETY: Token handle wrapped in `OwnedHandle`.
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut raw_token) }.is_err() {
        return (None, None, false, exe_path);
    }
    let Some(token) = OwnedHandle::from_raw(raw_token) else {
        return (None, None, false, exe_path);
    };

    let mut elev = TOKEN_ELEVATION::default();
    let mut ret_len = 0u32;
    // SAFETY: Valid token handle and output buffer size.
    let is_elevated = unsafe {
        GetTokenInformation(
            token.as_raw(),
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut core::ffi::c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    }
    .is_ok()
        && elev.TokenIsElevated != 0;

    let mut needed = 0u32;
    // SAFETY: Size query.
    let _ = unsafe { GetTokenInformation(token.as_raw(), TokenUser, None, 0, &mut needed) };
    let mut username = None;
    let mut user_sid = None;
    if needed > 0 && needed < 65_536 {
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: Buffer matches `needed`.
        if unsafe {
            GetTokenInformation(
                token.as_raw(),
                TokenUser,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                needed,
                &mut needed,
            )
        }
        .is_ok()
        {
            // SAFETY: Valid `TOKEN_USER` initialized by `GetTokenInformation`.
            let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
            user_sid = sid_to_string(user.User.Sid);
            let mut nbuf = vec![0u16; 256];
            let mut dbuf = vec![0u16; 256];
            let mut nlen = nbuf.len() as u32;
            let mut dlen = dbuf.len() as u32;
            let mut suse = SID_NAME_USE::default();
            // SAFETY: Valid buffers and SID pointer.
            if unsafe {
                LookupAccountSidW(
                    None,
                    user.User.Sid,
                    Some(PWSTR(nbuf.as_mut_ptr())),
                    &mut nlen,
                    Some(PWSTR(dbuf.as_mut_ptr())),
                    &mut dlen,
                    &mut suse,
                )
            }
            .is_ok()
            {
                let n = OsString::from_wide(&nbuf[..nlen as usize])
                    .to_string_lossy()
                    .into_owned();
                let d = OsString::from_wide(&dbuf[..dlen as usize])
                    .to_string_lossy()
                    .into_owned();
                username = Some(if d.is_empty() { n } else { format!("{d}\\{n}") });
            }
        }
    }

    (username, user_sid, is_elevated, exe_path)
}
