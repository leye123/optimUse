//! Per-process memory counter querying via `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`).

use std::mem::size_of;

use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

use optimizer_common::Result;
use optimizer_core::{ProcessIdentity, ProcessMemorySnapshot};

use crate::handle::{map_win_error, open_process_verified};
use crate::process::enumerate::query_full_image_path;

/// Queries detailed Working Set, Private Bytes, PagefileUsage, and pool quota for one process.
pub fn query_process_memory(identity: ProcessIdentity) -> Result<ProcessMemorySnapshot> {
    let target = format!("pid:{}", identity.pid);
    let handle = open_process_verified(identity, PROCESS_QUERY_LIMITED_INFORMATION)?;

    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
        cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };

    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` starts identically to `PROCESS_MEMORY_COUNTERS`
    // and `cb` specifies the extended struct size as documented by Microsoft.
    unsafe {
        GetProcessMemoryInfo(
            handle.as_raw(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    }
    .map_err(|e| map_win_error("GetProcessMemoryInfo", &target, e))?;

    let name = query_full_image_path(handle.as_raw())
        .and_then(|p| p.rsplit(['\\', '/']).next().map(str::to_string))
        .unwrap_or_else(|| format!("pid:{}", identity.pid));

    Ok(ProcessMemorySnapshot {
        identity,
        name,
        working_set_bytes: pmc.WorkingSetSize as u64,
        peak_working_set_bytes: pmc.PeakWorkingSetSize as u64,
        private_bytes: pmc.PrivateUsage as u64,
        pagefile_usage_bytes: pmc.PagefileUsage as u64,
        quota_paged_pool_usage: pmc.QuotaPagedPoolUsage as u64,
        quota_nonpaged_pool_usage: pmc.QuotaNonPagedPoolUsage as u64,
        page_fault_count: pmc.PageFaultCount,
    })
}
