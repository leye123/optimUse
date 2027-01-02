//! System-wide physical, commit, pagefile, kernel, and cache memory metrics
//! via `GlobalMemoryStatusEx` and `GetPerformanceInfo`.

use std::mem::size_of;

use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use optimizer_common::Result;
use optimizer_core::SystemMemoryInfo;

use crate::handle::map_win_error;

/// Queries system-wide memory counters using strictly documented Win32 APIs.
pub fn query_system_memory() -> Result<SystemMemoryInfo> {
    let mut mem_status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };

    // SAFETY: `mem_status.dwLength` is set to exact struct size per Win32 contract.
    unsafe { GlobalMemoryStatusEx(&mut mem_status) }
        .map_err(|e| map_win_error("GlobalMemoryStatusEx", "system", e))?;

    let mut perf = PERFORMANCE_INFORMATION {
        cb: size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };

    // SAFETY: `perf.cb` is set to exact struct size per Win32 contract.
    let perf_ok = unsafe { GetPerformanceInfo(&mut perf, size_of::<PERFORMANCE_INFORMATION>() as u32) }.is_ok();

    let total_phys = mem_status.ullTotalPhys;
    let avail_phys = mem_status.ullAvailPhys;
    let used_phys = total_phys.saturating_sub(avail_phys);
    let mem_load_pct = if total_phys > 0 {
        (used_phys as f64 / total_phys as f64 * 100.0) as f32
    } else {
        mem_status.dwMemoryLoad as f32
    };

    let pagefile_total = mem_status.ullTotalPageFile;
    let pagefile_avail = mem_status.ullAvailPageFile;
    let pagefile_used = pagefile_total.saturating_sub(pagefile_avail);

    let (
        page_size,
        commit_total,
        commit_limit,
        commit_peak,
        system_cache,
        kernel_total,
        kernel_paged,
        kernel_nonpaged,
    ) = if perf_ok {
        let ps = perf.PageSize as u64;
        (
            ps,
            (perf.CommitTotal as u64).saturating_mul(ps),
            (perf.CommitLimit as u64).saturating_mul(ps),
            (perf.CommitPeak as u64).saturating_mul(ps),
            (perf.SystemCache as u64).saturating_mul(ps),
            (perf.KernelTotal as u64).saturating_mul(ps),
            (perf.KernelPaged as u64).saturating_mul(ps),
            (perf.KernelNonpaged as u64).saturating_mul(ps),
        )
    } else {
        (4096, pagefile_used, pagefile_total, pagefile_used, 0, 0, 0, 0)
    };

    let pdh = crate::memory::pdh_memory::query_pdh_memory_lists();

    Ok(SystemMemoryInfo {
        total_physical_bytes: total_phys,
        used_physical_bytes: used_phys,
        available_physical_bytes: avail_phys,
        memory_load_pct: mem_load_pct,
        commit_total_bytes: commit_total,
        commit_limit_bytes: commit_limit,
        commit_peak_bytes: commit_peak,
        pagefile_total_bytes: pagefile_total,
        pagefile_available_bytes: pagefile_avail,
        pagefile_used_bytes: pagefile_used,
        system_cache_bytes: system_cache,
        kernel_total_bytes: kernel_total,
        kernel_paged_bytes: kernel_paged,
        kernel_nonpaged_bytes: kernel_nonpaged,
        page_size_bytes: page_size,
        standby_bytes: pdh.map(|p| p.standby_total_bytes),
        standby_core_bytes: pdh.map(|p| p.standby_core_bytes),
        standby_normal_bytes: pdh.map(|p| p.standby_normal_bytes),
        standby_reserve_bytes: pdh.map(|p| p.standby_reserve_bytes),
        modified_page_list_bytes: pdh.map(|p| p.modified_page_list_bytes),
        free_and_zero_bytes: pdh.map(|p| p.free_and_zero_bytes),
        timestamp_ms: chrono::Utc::now().timestamp_millis(),
    })
}
