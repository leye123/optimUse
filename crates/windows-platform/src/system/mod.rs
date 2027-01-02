//! Host OS info, system uptime (`GetTickCount64`), disk info, and documented Windows Power Plan
//! management (`PowerEnumerate`, `PowerGetActiveScheme`, `PowerSetActiveScheme`, `PowerReadFriendlyName`).

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;

use sysinfo::{Disks, System};
use windows::core::GUID;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Power::{
    PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName, PowerSetActiveScheme,
    ACCESS_SCHEME,
};
use windows::Win32::System::SystemInformation::GetTickCount64;

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{CpuCoreEfficiency, DiskInfo, PowerPlanInfo, SystemStaticInfo};

use crate::cpu::{active_processor_group_count, query_system_cpu_sets};
use crate::handle::LocalAllocGuard;

/// Returns Windows uptime in seconds using `GetTickCount64`.
pub fn system_uptime_secs() -> u64 {
    // SAFETY: `GetTickCount64` takes no parameters and cannot fail.
    unsafe { GetTickCount64() / 1000 }
}

/// Queries static OS, CPU, processor group, and CPU Set topology information.
pub fn query_static_info() -> Result<SystemStaticInfo> {
    let mut sys = System::new()
        .map_err(|e| OptimizerError::ConfigError(format!("sysinfo System::new failed: {e}")))?;
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::everything());

    let cpu_brand = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown CPU".to_string());

    let logical_count = sys.cpus().len() as u32;
    let physical_count = System::physical_core_count()
        .ok()
        .unwrap_or(logical_count as usize) as u32;

    let (cpu_sets_supported, cpu_sets) = match query_system_cpu_sets() {
        Ok(sets) => (true, sets),
        Err(e) => {
            tracing::warn!(error = %e, "GetSystemCpuSetInformation unavailable; degrading gracefully");
            (false, Vec::new())
        }
    };
    let group_count = active_processor_group_count(&cpu_sets);

    let has_hybrid_cores = cpu_sets
        .iter()
        .any(|c| matches!(c.core_type, CpuCoreEfficiency::Performance | CpuCoreEfficiency::Efficiency));

    Ok(SystemStaticInfo {
        os_name: System::name()
            .ok()
            .unwrap_or_else(|| "Windows".to_string()),
        os_version: System::os_version()
            .ok()
            .unwrap_or_else(|| "Unknown".to_string()),
        os_build: System::kernel_version()
            .ok()
            .unwrap_or_else(|| "Unknown".to_string()),
        architecture: std::env::consts::ARCH.to_string(),
        hostname: System::host_name()
            .ok()
            .unwrap_or_else(|| "localhost".to_string()),
        cpu_brand,
        physical_core_count: physical_count,
        logical_processor_count: logical_count,
        processor_group_count: group_count,
        has_hybrid_cores,
        cpu_sets_supported,
        cpu_sets,
    })
}

/// Queries mounted Windows disks and capacity/usage statistics.
pub fn query_disks() -> Result<Vec<DiskInfo>> {
    let disks = Disks::new_with_refreshed_list()
        .map_err(|e| OptimizerError::ConfigError(format!("sysinfo Disks init failed: {e}")))?;
    let mut out = Vec::with_capacity(disks.len());

    for d in disks.iter() {
        let total = d.total_space();
        let avail = d.available_space();
        let used = total.saturating_sub(avail);
        let usage_pct = if total > 0 {
            (used as f64 / total as f64 * 100.0) as f32
        } else {
            0.0
        };
        let usage = d.usage();

        out.push(DiskInfo {
            name: d.name().to_string_lossy().into_owned(),
            mount_point: d.mount_point().to_string_lossy().into_owned(),
            file_system: d.file_system().to_string_lossy().into_owned(),
            total_bytes: total,
            used_bytes: used,
            available_bytes: avail,
            usage_pct,
            read_bytes_per_sec: Some(usage.read_bytes),
            written_bytes_per_sec: Some(usage.written_bytes),
        });
    }

    Ok(out)
}

/// Returns the GUID string (hyphenated uppercase) of the active Windows Power Scheme.
pub fn get_active_power_plan() -> Result<String> {
    let mut raw_guid: *mut GUID = core::ptr::null_mut();
    // SAFETY: `PowerGetActiveScheme` allocates a `GUID` via `LocalAlloc`, wrapped in `LocalAllocGuard`.
    let status = unsafe { PowerGetActiveScheme(None, &mut raw_guid) };
    if status != ERROR_SUCCESS {
        return Err(OptimizerError::Win32Error {
            api: "PowerGetActiveScheme",
            code: status.0,
            message: format!("PowerGetActiveScheme failed with status {}", status.0),
        });
    }

    // SAFETY: `raw_guid` was allocated by `PowerGetActiveScheme` using `LocalAlloc`.
    let guard = unsafe { LocalAllocGuard::new(raw_guid) }.ok_or_else(|| OptimizerError::Win32Error {
        api: "PowerGetActiveScheme",
        code: 0,
        message: "Returned null GUID pointer".to_string(),
    })?;

    // SAFETY: `guard` points to a valid `GUID` alive for this scope.
    let guid = unsafe { *guard.as_ptr() };
    Ok(format_guid(&guid))
}

/// Lists all Windows Power Plans using documented `PowerEnumerate` and `PowerReadFriendlyName`.
pub fn list_power_plans() -> Result<Vec<PowerPlanInfo>> {
    let active_guid = get_active_power_plan().unwrap_or_default();
    let mut plans = Vec::new();

    for index in 0u32..128 {
        let mut guid = GUID::zeroed();
        let mut buf_size = core::mem::size_of::<GUID>() as u32;

        // SAFETY: Output buffer holds exactly one `GUID` and `buf_size` matches its byte length.
        let status = unsafe {
            PowerEnumerate(
                None,
                None,
                None,
                ACCESS_SCHEME,
                index,
                Some(&mut guid as *mut GUID as *mut u8),
                &mut buf_size,
            )
        };

        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != ERROR_SUCCESS {
            return Err(OptimizerError::Win32Error {
                api: "PowerEnumerate",
                code: status.0,
                message: format!("PowerEnumerate failed at index {index} with code {}", status.0),
            });
        }

        let guid_str = format_guid(&guid);
        let name = read_power_scheme_name(&guid).unwrap_or_else(|| guid_str.clone());
        let is_active = guid_str.eq_ignore_ascii_case(&active_guid);

        plans.push(PowerPlanInfo {
            guid: guid_str,
            name,
            is_active,
        });
    }

    Ok(plans)
}

/// Switches the active Windows Power Scheme using `PowerSetActiveScheme` and verifies activation.
pub fn set_active_power_plan(guid_str: &str) -> Result<String> {
    let guid = parse_guid(guid_str)?;

    // SAFETY: `guid` is a valid stack `GUID` passed by pointer to `PowerSetActiveScheme`.
    let status = unsafe { PowerSetActiveScheme(None, Some(&guid)) };
    if status != ERROR_SUCCESS {
        return Err(OptimizerError::Win32Error {
            api: "PowerSetActiveScheme",
            code: status.0,
            message: format!("PowerSetActiveScheme failed with code {}", status.0),
        });
    }

    get_active_power_plan()
}

fn read_power_scheme_name(scheme_guid: &GUID) -> Option<String> {
    let mut size: u32 = 0;
    // SAFETY: Size-query call passing `None` buffer.
    let status = unsafe {
        PowerReadFriendlyName(None, Some(scheme_guid), None, None, None, &mut size)
    };
    if (status != ERROR_SUCCESS && status != ERROR_MORE_DATA) || size == 0 || size > 16_384 {
        return None;
    }

    let mut bytes = vec![0u8; size as usize];
    // SAFETY: Buffer length matches `size`.
    let status2 = unsafe {
        PowerReadFriendlyName(
            None,
            Some(scheme_guid),
            None,
            None,
            Some(bytes.as_mut_ptr()),
            &mut size,
        )
    };
    if status2 != ERROR_SUCCESS {
        return None;
    }

    let wide: Vec<u16> = bytes[..(size as usize).min(bytes.len())]
        .as_chunks::<2>().0.iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&w| w != 0)
        .collect();
    Some(OsString::from_wide(&wide).to_string_lossy().into_owned())
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn parse_guid(s: &str) -> Result<GUID> {
    let clean = s.trim().trim_matches('{').trim_matches('}');
    let parts: Vec<&str> = clean.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return Err(OptimizerError::InvalidArgument(format!(
            "Invalid Windows Power Plan GUID: '{s}'"
        )));
    }

    let d1 = u32::from_str_radix(parts[0], 16)
        .map_err(|_| OptimizerError::InvalidArgument(format!("Invalid GUID segment: {s}")))?;
    let d2 = u16::from_str_radix(parts[1], 16)
        .map_err(|_| OptimizerError::InvalidArgument(format!("Invalid GUID segment: {s}")))?;
    let d3 = u16::from_str_radix(parts[2], 16)
        .map_err(|_| OptimizerError::InvalidArgument(format!("Invalid GUID segment: {s}")))?;
    let d4_hi = u16::from_str_radix(parts[3], 16)
        .map_err(|_| OptimizerError::InvalidArgument(format!("Invalid GUID segment: {s}")))?;
    let d4_lo = u64::from_str_radix(parts[4], 16)
        .map_err(|_| OptimizerError::InvalidArgument(format!("Invalid GUID segment: {s}")))?;

    let mut d4 = [0u8; 8];
    d4[0] = (d4_hi >> 8) as u8;
    d4[1] = (d4_hi & 0xFF) as u8;
    for i in 0..6 {
        d4[2 + i] = ((d4_lo >> ((5 - i) * 8)) & 0xFF) as u8;
    }

    Ok(GUID::from_values(d1, d2, d3, d4))
}

#[cfg(test)]
mod tests {
    use crate::WindowsPlatform;
    use optimizer_core::{
        MemoryPlatform, PowerPlatform, PriorityClass, ProcessPlatform, SystemPlatform,
    };

    #[test]
    fn real_windows_enumerate_memory_cpu_sets_and_power_plans() {
        let plat = WindowsPlatform::new();

        // 1. Process enumeration must find our own test runner process.
        let procs = plat.enumerate_processes().expect("enumerate_processes");
        assert!(!procs.is_empty());
        let my_pid = std::process::id();
        let me = procs
            .iter()
            .find(|p| p.identity.pid == my_pid)
            .expect("current test process must appear in Toolhelp32 enumeration");
        assert!(me.identity.creation_time_100ns > 0);
        assert!(me.working_set_bytes > 0);
        assert!(me.exe_path.is_some());

        // 2. Priority modification + read-back verification + clean restore on current process.
        let orig_prio = plat.get_priority(me.identity).expect("get_priority");
        let temp_prio = if orig_prio == PriorityClass::BelowNormal {
            PriorityClass::Normal
        } else {
            PriorityClass::BelowNormal
        };
        let verified = plat
            .set_priority(me.identity, temp_prio)
            .expect("set_priority");
        assert_eq!(verified, temp_prio);
        let restored = plat
            .set_priority(me.identity, orig_prio)
            .expect("restore priority");
        assert_eq!(restored, orig_prio);

        // 3. System CPU Sets query + process CPU Sets set/reset verification.
        let cpu_sets = plat.query_cpu_sets().expect("query_system_cpu_sets");
        assert!(!cpu_sets.is_empty());
        let first_id = cpu_sets[0].id;
        let applied = plat
            .set_cpu_sets(me.identity, &[first_id])
            .expect("set_cpu_sets");
        assert!(applied.cpu_set_ids.contains(&first_id) || applied.legacy_mask.is_some());
        let reset = plat.set_cpu_sets(me.identity, &[]).expect("reset cpu_sets");
        assert!(reset.cpu_set_ids.is_empty());

        // 4. System memory & process memory & EmptyWorkingSet on current process.
        let sys_mem = plat.query_system_memory().expect("query_system_memory");
        assert!(sys_mem.total_physical_bytes > 0);
        assert!(sys_mem.commit_limit_bytes > 0);
        let proc_mem_before = plat
            .query_process_memory(me.identity)
            .expect("query_process_memory");
        assert!(proc_mem_before.working_set_bytes > 0);
        plat.empty_working_set(me.identity)
            .expect("empty_working_set on self");

        // 5. Power plans enumeration via public PowerEnumerate.
        let plans = plat.list_power_plans().expect("list_power_plans");
        assert!(!plans.is_empty());
        assert!(plans.iter().any(|p| p.is_active));

        // 6. EcoQoS Efficiency Mode roundtrip on current process via public ProcessPowerThrottling.
        if let Ok(orig_eco) = plat.get_efficiency_mode(me.identity) {
            let enabled_verified = plat
                .set_efficiency_mode(me.identity, true)
                .expect("enable EcoQoS on self");
            assert!(enabled_verified);
            let restored_eco = plat
                .set_efficiency_mode(me.identity, orig_eco)
                .expect("restore EcoQoS on self");
            assert_eq!(restored_eco, orig_eco);
        }

        // 7. Static info & uptime.
        let info = plat.query_static_info().expect("query_static_info");
        assert!(info.logical_processor_count >= 1);
        assert!(plat.system_uptime_secs() > 0);
    }

    #[test]
    fn soak_enumeration_and_memory_no_handle_leak() {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

        let plat = WindowsPlatform::new();

        // Warm-up passes initialize one-time caches & PDH query handle.
        for _ in 0..3 {
            let _ = plat.enumerate_processes().expect("warmup enum");
            let _ = plat.query_system_memory().expect("warmup mem");
            let _ = plat.query_cpu_sets().expect("warmup cpu sets");
        }

        let mut before_handles: u32 = 0;
        // SAFETY: Valid pseudo-handle `GetCurrentProcess()` and stack output pointer.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut before_handles) }
            .expect("GetProcessHandleCount before");

        for _ in 0..25 {
            let procs = plat.enumerate_processes().expect("soak enum");
            assert!(!procs.is_empty());
            let mem = plat.query_system_memory().expect("soak mem");
            assert!(mem.total_physical_bytes > 0);
            let _ = plat.query_cpu_sets().expect("soak cpu sets");
        }

        let mut after_handles: u32 = 0;
        // SAFETY: Valid pseudo-handle `GetCurrentProcess()` and stack output pointer.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut after_handles) }
            .expect("GetProcessHandleCount after");

        // Each pass opens hundreds of process & token handles; zero RAII leaks means handle count
        // remains flat (allowing tiny +/-16 OS threadpool/runtime jitter across 25 passes).
        let delta = after_handles.saturating_sub(before_handles);
        assert!(
            delta <= 16,
            "Possible Windows HANDLE leak across 25 soak cycles: before={before_handles}, after={after_handles} (delta={delta})"
        );
    }
}
