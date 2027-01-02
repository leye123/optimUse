//! Windows process enumeration using Toolhelp32 + least-privilege `OpenProcess`.
//!
//! Handles exited processes, access denied (PPL / elevated targets), and PID reuse gracefully
//! without ever aborting enumeration or holding persistent process handles.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::sync::OnceLock;

use parking_lot::Mutex;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{FILETIME, HANDLE};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, LookupAccountSidW, TokenElevation, TokenUser, PSID, SID_NAME_USE,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetPriorityClass, GetProcessAffinityMask, GetProcessDefaultCpuSets, GetProcessHandleCount,
    GetProcessTimes, IsProcessCritical, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{
    normalize_cpu_sets, PriorityClass, ProcessIdentity, ProcessStatus, RawProcessSample,
};

use crate::handle::{
    filetime_to_u64, filetime_to_unix_ms, map_win_error, LocalAllocGuard, OwnedHandle,
};

#[derive(Debug, Clone)]
struct CachedProcessMeta {
    exe_path: Option<String>,
    username: Option<String>,
    user_sid: Option<String>,
    session_id: Option<u32>,
    is_elevated: Option<bool>,
}

#[derive(Default)]
struct ProcessMetaCache {
    by_identity: HashMap<ProcessIdentity, CachedProcessMeta>,
    sid_to_account: HashMap<String, Option<String>>,
}

static PROCESS_META_CACHE: OnceLock<Mutex<ProcessMetaCache>> = OnceLock::new();

fn meta_cache() -> &'static Mutex<ProcessMetaCache> {
    PROCESS_META_CACHE.get_or_init(|| Mutex::new(ProcessMetaCache::default()))
}

const MAX_CACHED_SIDS: usize = 256;

/// Enumerates all running Windows processes using `CreateToolhelp32Snapshot` + `Process32FirstW/NextW`,
/// caching immutable per-`ProcessIdentity` metadata (`exe_path`, token user/SID, elevation, session)
/// and pruning exited instances every pass to minimize per-second Win32 syscall overhead.
pub fn enumerate_processes() -> Result<Vec<RawProcessSample>> {
    // SAFETY: `CreateToolhelp32Snapshot` with `TH32CS_SNAPPROCESS` takes plain integer arguments
    // and returns an owned snapshot handle wrapped immediately in `OwnedHandle`.
    let raw_snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| map_win_error("CreateToolhelp32Snapshot", "system", e))?;
    let snapshot = OwnedHandle::from_raw(raw_snap).ok_or_else(|| OptimizerError::Win32Error {
        api: "CreateToolhelp32Snapshot",
        code: 0,
        message: "Returned invalid snapshot handle".to_string(),
    })?;

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut results = Vec::with_capacity(256);
    let mut live_identities = HashSet::with_capacity(256);

    // SAFETY: `snapshot` is a valid Toolhelp32 snapshot handle and `entry.dwSize` is initialized.
    let first_ok = unsafe { Process32FirstW(snapshot.as_raw(), &mut entry) };
    if first_ok.is_err() {
        meta_cache().lock().by_identity.clear();
        return Ok(results);
    }

    loop {
        let pid = entry.th32ProcessID;
        let parent_pid = entry.th32ParentProcessID;
        let thread_count = entry.cntThreads;
        let name = utf16_null_terminated_to_string(&entry.szExeFile);

        let sample = collect_single_process(pid, parent_pid, thread_count, name);
        if sample.identity.creation_time_100ns != 0 {
            live_identities.insert(sample.identity);
        }
        results.push(sample);

        // SAFETY: `snapshot` remains valid for the duration of this loop; `entry` is reused.
        if unsafe { Process32NextW(snapshot.as_raw(), &mut entry) }.is_err() {
            break;
        }
    }

    // Prune exited process identities every tick so cache stays strictly bounded by live processes.
    {
        let mut cache = meta_cache().lock();
        cache.by_identity.retain(|id, _| live_identities.contains(id));
        if cache.sid_to_account.len() > MAX_CACHED_SIDS {
            cache.sid_to_account.clear();
        }
    }

    Ok(results)
}

fn collect_single_process(
    pid: u32,
    parent_pid: u32,
    thread_count: u32,
    name: String,
) -> RawProcessSample {
    let mut sample = RawProcessSample {
        identity: ProcessIdentity::new(pid, 0),
        parent_pid,
        name,
        exe_path: None,
        start_time_unix_ms: None,
        kernel_time_100ns: 0,
        user_time_100ns: 0,
        working_set_bytes: 0,
        peak_working_set_bytes: 0,
        private_bytes: 0,
        pagefile_usage_bytes: 0,
        thread_count,
        handle_count: 0,
        priority: None,
        efficiency_mode: None,
        cpu_sets: Vec::new(),
        affinity_mask: None,
        username: None,
        user_sid: None,
        session_id: None,
        is_elevated: None,
        is_critical: pid == 0 || pid == 4,
        access_limited: false,
        status: ProcessStatus::Running,
    };

    if pid == 0 || pid == 4 {
        sample.session_id = Some(0);
        sample.access_limited = true;
        return sample;
    }

    // Open with least-privilege PROCESS_QUERY_LIMITED_INFORMATION.
    // SAFETY: `OpenProcess` with read-only limited query access; handle wrapped in `OwnedHandle`
    // and closed before returning from this function.
    let Ok(raw_handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        sample.session_id = process_session_id(pid);
        sample.access_limited = true;
        return sample;
    };

    let Some(handle) = OwnedHandle::from_raw(raw_handle) else {
        sample.session_id = process_session_id(pid);
        sample.access_limited = true;
        return sample;
    };

    let h = handle.as_raw();

    // 1. Process times (creation time uniquely identifies process instance alongside PID).
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: Valid handle + valid stack pointers.
    if unsafe { GetProcessTimes(h, &mut creation, &mut exit, &mut kernel, &mut user) }.is_ok() {
        let creation_100ns = filetime_to_u64(creation);
        sample.identity = ProcessIdentity::new(pid, creation_100ns);
        sample.start_time_unix_ms = filetime_to_unix_ms(creation_100ns);
        sample.kernel_time_100ns = filetime_to_u64(kernel);
        sample.user_time_100ns = filetime_to_u64(user);
    }

    // 2. Immutable per-identity metadata (full path, session ID, token user/SID/elevation):
    //    served from cache when `creation_time_100ns` matches, cutting redundant LSA/token syscalls.
    let cached_meta = if sample.identity.creation_time_100ns != 0 {
        meta_cache().lock().by_identity.get(&sample.identity).cloned()
    } else {
        None
    };

    if let Some(meta) = cached_meta {
        sample.exe_path = meta.exe_path;
        sample.username = meta.username;
        sample.user_sid = meta.user_sid;
        sample.session_id = meta.session_id;
        sample.is_elevated = meta.is_elevated;
    } else {
        let exe_path = query_full_image_path(h);
        let session_id = process_session_id(pid);
        let (username, user_sid, is_elevated) = query_token_user_and_elevation(h);
        if sample.identity.creation_time_100ns != 0 {
            meta_cache().lock().by_identity.insert(
                sample.identity,
                CachedProcessMeta {
                    exe_path: exe_path.clone(),
                    username: username.clone(),
                    user_sid: user_sid.clone(),
                    session_id,
                    is_elevated,
                },
            );
        }
        sample.exe_path = exe_path;
        sample.username = username;
        sample.user_sid = user_sid;
        sample.session_id = session_id;
        sample.is_elevated = is_elevated;
    }

    // 3. Memory counters (WorkingSet, PeakWorkingSet, PagefileUsage, PrivateUsage).
    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` is ABI-compatible with `PROCESS_MEMORY_COUNTERS`
    // when `cb` is set to `size_of::<PROCESS_MEMORY_COUNTERS_EX>()`.
    if unsafe {
        GetProcessMemoryInfo(
            h,
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    }
    .is_ok()
    {
        sample.working_set_bytes = pmc.WorkingSetSize as u64;
        sample.peak_working_set_bytes = pmc.PeakWorkingSetSize as u64;
        sample.pagefile_usage_bytes = pmc.PagefileUsage as u64;
        sample.private_bytes = pmc.PrivateUsage as u64;
    }

    // 4. Handle count.
    let mut handle_count: u32 = 0;
    // SAFETY: Valid handle + stack output pointer.
    if unsafe { GetProcessHandleCount(h, &mut handle_count) }.is_ok() {
        sample.handle_count = handle_count;
    }

    // 5. Priority class & EcoQoS Efficiency Mode (`ProcessPowerThrottling`).
    // SAFETY: Valid handle with query permission.
    let raw_priority = unsafe { GetPriorityClass(h) };
    if raw_priority != 0 {
        sample.priority = PriorityClass::from_win32_raw(raw_priority);
    }
    sample.efficiency_mode = crate::process::efficiency::query_efficiency_mode_handle(h);

    // 6. CPU Sets (supports >64 logical CPUs) + legacy affinity mask fallback info.
    sample.cpu_sets = query_default_cpu_sets(h);
    let mut proc_mask: usize = 0;
    let mut sys_mask: usize = 0;
    // SAFETY: Valid handle + stack output pointers.
    if unsafe { GetProcessAffinityMask(h, &mut proc_mask, &mut sys_mask) }.is_ok() {
        sample.affinity_mask = Some(proc_mask as u64);
    }

    // 7. Critical process flag (`IsProcessCritical` — fast single syscall, kept live).
    let mut critical = BOOL(0);
    // SAFETY: Valid handle with PROCESS_QUERY_LIMITED_INFORMATION.
    if unsafe { IsProcessCritical(h, &mut critical) }.is_ok() {
        sample.is_critical = critical.as_bool();
    }

    sample
}

/// Queries the Win32 full executable image path for an open process handle.
pub(crate) fn query_full_image_path(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: Buffer length matches `len`; Win32 writes at most `len` UTF-16 code units.
    if unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
    }
    .is_ok()
    {
        return Some(OsString::from_wide(&buf[..len as usize]).to_string_lossy().into_owned());
    }

    // Retry once with an extended path buffer for long paths (>512 chars).
    let mut large_buf = vec![0u16; 4096];
    let mut large_len = large_buf.len() as u32;
    // SAFETY: Buffer length matches `large_len`.
    if unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(large_buf.as_mut_ptr()),
            &mut large_len,
        )
    }
    .is_ok()
    {
        return Some(
            OsString::from_wide(&large_buf[..large_len as usize])
                .to_string_lossy()
                .into_owned(),
        );
    }

    None
}

/// Queries default CPU Set IDs for an open process handle using the two-call pattern.
pub(crate) fn query_default_cpu_sets(handle: HANDLE) -> Vec<u32> {
    let mut required: u32 = 0;
    // SAFETY: First call queries required count with `None` buffer.
    let _ = unsafe { GetProcessDefaultCpuSets(handle, None, &mut required) };
    if required == 0 {
        return Vec::new();
    }

    let mut ids = vec![0u32; required as usize];
    let mut written: u32 = 0;
    // SAFETY: `ids` has capacity for `required` u32 elements.
    if unsafe { GetProcessDefaultCpuSets(handle, Some(&mut ids), &mut written) }.as_bool() {
        ids.truncate(written as usize);
        normalize_cpu_sets(&ids)
    } else {
        Vec::new()
    }
}

/// Queries the Windows Session ID of a process via `ProcessIdToSessionId`.
pub fn process_session_id(pid: u32) -> Option<u32> {
    if pid == 0 {
        return Some(0);
    }
    let mut session_id: u32 = 0;
    // SAFETY: `ProcessIdToSessionId` writes into a valid stack `u32`.
    if unsafe { ProcessIdToSessionId(pid, &mut session_id) }.is_ok() {
        Some(session_id)
    } else {
        None
    }
}

/// Converts a Windows `PSID` into its canonical string form (e.g. `"S-1-5-21-..."`) using
/// `ConvertSidToStringSidW` and frees the OS-allocated buffer via `LocalAllocGuard`.
pub fn sid_to_string(sid: PSID) -> Option<String> {
    let mut sid_pwstr = PWSTR::null();
    // SAFETY: `sid` is valid for the duration of the call; Windows allocates `sid_pwstr` via
    // `LocalAlloc`, which we immediately wrap in `LocalAllocGuard`.
    if unsafe { ConvertSidToStringSidW(sid, &mut sid_pwstr) }.is_err() {
        return None;
    }
    // SAFETY: `sid_pwstr.0` was allocated by `ConvertSidToStringSidW` via `LocalAlloc`.
    let _guard = unsafe { LocalAllocGuard::new(sid_pwstr.0 as *mut core::ffi::c_void) }?;
    // SAFETY: `sid_pwstr` is a valid null-terminated UTF-16 string owned by `_guard`.
    unsafe { sid_pwstr.to_string().ok() }
}

/// Queries token elevation, canonical SID string, and `DOMAIN\User` account name for a process handle.
pub(crate) fn query_token_user_and_elevation(
    handle: HANDLE,
) -> (Option<String>, Option<String>, Option<bool>) {
    let mut raw_token = HANDLE::default();
    // SAFETY: `OpenProcessToken` returns a token handle immediately wrapped in `OwnedHandle`.
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut raw_token) }.is_err() {
        return (None, None, None);
    }
    let Some(token) = OwnedHandle::from_raw(raw_token) else {
        return (None, None, None);
    };

    // Elevation
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len: u32 = 0;
    // SAFETY: `elevation` size matches `size_of::<TOKEN_ELEVATION>()`.
    let is_elevated = if unsafe {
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
        Some(elevation.TokenIsElevated != 0)
    } else {
        None
    };

    // User SID -> Canonical SID String + Account Name
    let mut needed: u32 = 0;
    // SAFETY: Size-query call with `None` buffer.
    let _ = unsafe { GetTokenInformation(token.as_raw(), TokenUser, None, 0, &mut needed) };
    let (username, user_sid) = if needed > 0 && needed < 65_536 {
        let mut buf = vec![0u8; needed as usize];
        // SAFETY: `buf` has exact size `needed` returned by Windows.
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
            // SAFETY: Buffer contains a valid `TOKEN_USER` struct initialized by `GetTokenInformation`.
            let token_user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
            let sid_str = sid_to_string(token_user.User.Sid);
            let account = lookup_sid_account_cached(token_user.User.Sid, sid_str.as_deref());
            (account, sid_str)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    (username, user_sid, is_elevated)
}

fn lookup_sid_account_cached(sid: PSID, sid_str: Option<&str>) -> Option<String> {
    if let Some(key) = sid_str
        && let Some(cached) = meta_cache().lock().sid_to_account.get(key).cloned()
    {
        return cached;
    }
    let resolved = lookup_sid_account(sid);
    if let Some(key) = sid_str {
        meta_cache()
            .lock()
            .sid_to_account
            .insert(key.to_string(), resolved.clone());
    }
    resolved
}

fn lookup_sid_account(sid: windows::Win32::Security::PSID) -> Option<String> {
    let mut name_buf = vec![0u16; 256];
    let mut domain_buf = vec![0u16; 256];
    let mut name_len = name_buf.len() as u32;
    let mut domain_len = domain_buf.len() as u32;
    let mut sid_use = SID_NAME_USE::default();

    // SAFETY: Buffers match lengths passed to `LookupAccountSidW`, and `sid` is valid
    // for the lifetime of the `TOKEN_USER` buffer in caller.
    let ok = unsafe {
        LookupAccountSidW(
            None,
            sid,
            Some(PWSTR(name_buf.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain_buf.as_mut_ptr())),
            &mut domain_len,
            &mut sid_use,
        )
    };
    if ok.is_err() {
        return None;
    }

    let name = OsString::from_wide(&name_buf[..name_len as usize])
        .to_string_lossy()
        .into_owned();
    let domain = OsString::from_wide(&domain_buf[..domain_len as usize])
        .to_string_lossy()
        .into_owned();

    if domain.is_empty() {
        Some(name)
    } else {
        Some(format!("{domain}\\{name}"))
    }
}

fn utf16_null_terminated_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    OsString::from_wide(&slice[..end])
        .to_string_lossy()
        .into_owned()
}
