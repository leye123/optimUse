//! Process CPU Sets (`GetProcessDefaultCpuSets` / `SetProcessDefaultCpuSets`)
//! with multi-group (>64 logical CPU) awareness and graceful fallback to
//! `GetProcessAffinityMask` / `SetProcessAffinityMask`.

use windows::Win32::System::Threading::{
    GetProcessAffinityMask, GetProcessDefaultCpuSets, SetProcessAffinityMask,
    SetProcessDefaultCpuSets, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    PROCESS_SET_LIMITED_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{CpuAffinityInfo, ProcessIdentity};

use crate::cpu::query_system_cpu_sets;
use crate::handle::{map_win_error, open_process_verified};

/// Reads the current CPU Sets and legacy affinity mask of a process.
pub fn get_process_cpu_affinity(identity: ProcessIdentity) -> Result<CpuAffinityInfo> {
    let handle = open_process_verified(identity, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let h = handle.as_raw();

    let mut required: u32 = 0;
    // SAFETY: Two-call query for `GetProcessDefaultCpuSets` count.
    let first = unsafe { GetProcessDefaultCpuSets(h, None, &mut required) };
    let (uses_cpu_sets, cpu_set_ids) = if first.as_bool() && required == 0 {
        (true, Vec::new())
    } else if required > 0 {
        let mut buf = vec![0u32; required as usize];
        let mut written: u32 = 0;
        // SAFETY: `buf` length equals `required`.
        if unsafe { GetProcessDefaultCpuSets(h, Some(&mut buf), &mut written) }.as_bool() {
            buf.truncate(written as usize);
            (true, buf)
        } else {
            (false, Vec::new())
        }
    } else {
        (false, Vec::new())
    };

    let mut proc_mask: usize = 0;
    let mut sys_mask: usize = 0;
    // SAFETY: Valid handle + stack output pointers.
    let (legacy_mask, system_mask) =
        if unsafe { GetProcessAffinityMask(h, &mut proc_mask, &mut sys_mask) }.is_ok() {
            (Some(proc_mask as u64), Some(sys_mask as u64))
        } else {
            (None, None)
        };

    Ok(CpuAffinityInfo {
        cpu_set_ids,
        legacy_mask,
        system_mask,
        uses_cpu_sets,
    })
}

/// Applies process default CPU Sets (passing an empty slice resets to all CPUs),
/// gracefully falling back to `SetProcessAffinityMask` if CPU Sets API is unavailable
/// and the selection fits in processor group 0.
/// Always re-reads OS state to verify the result.
pub fn set_process_cpu_sets(
    identity: ProcessIdentity,
    cpu_set_ids: &[u32],
) -> Result<CpuAffinityInfo> {
    let target = format!("pid:{}", identity.pid);

    // Try modern CPU Sets API first (supports >64 logical CPUs across all processor groups).
    let handle = open_process_verified(
        identity,
        PROCESS_SET_LIMITED_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
    )?;

    let slice_opt = if cpu_set_ids.is_empty() {
        None
    } else {
        Some(cpu_set_ids)
    };

    // SAFETY: `handle` is verified with PROCESS_SET_LIMITED_INFORMATION; slice pointer/length are valid.
    let set_res = unsafe { SetProcessDefaultCpuSets(handle.as_raw(), slice_opt) };

    if !set_res.as_bool() {
        let err = windows::core::Error::from_thread();
        // Attempt graceful fallback to legacy single-group affinity mask if all requested CPU sets
        // reside in processor group 0 (< 64 logical processors).
        tracing::warn!(
            pid = identity.pid,
            error = %err,
            "SetProcessDefaultCpuSets failed; evaluating legacy SetProcessAffinityMask fallback"
        );
        if let Some(mask) = build_group0_affinity_mask(cpu_set_ids)? {
            let legacy_handle = open_process_verified(
                identity,
                PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            )?;
            // SAFETY: Valid verified handle with PROCESS_SET_INFORMATION and non-zero bitmask.
            unsafe { SetProcessAffinityMask(legacy_handle.as_raw(), mask as usize) }
                .map_err(|e| map_win_error("SetProcessAffinityMask", &target, e))?;
        } else {
            return Err(map_win_error("SetProcessDefaultCpuSets", &target, err));
        }
    }

    // Re-read OS state to confirm.
    get_process_cpu_affinity(identity)
}

fn build_group0_affinity_mask(cpu_set_ids: &[u32]) -> Result<Option<u64>> {
    let all_sets = query_system_cpu_sets()?;
    if all_sets.is_empty() {
        return Ok(None);
    }

    if cpu_set_ids.is_empty() {
        let mut full_mask: u64 = 0;
        for set in all_sets.iter().filter(|s| s.group == 0 && s.logical_processor_index < 64) {
            full_mask |= 1u64 << set.logical_processor_index;
        }
        return Ok((full_mask != 0).then_some(full_mask));
    }

    let mut mask: u64 = 0;
    for &id in cpu_set_ids {
        let Some(info) = all_sets.iter().find(|s| s.id == id) else {
            return Err(OptimizerError::InvalidArgument(format!(
                "Unknown CPU Set ID: {id}"
            )));
        };
        if info.group != 0 || info.logical_processor_index >= 64 {
            // Cannot represent multi-group / >=64 logical CPU selection in legacy 64-bit affinity mask.
            return Ok(None);
        }
        mask |= 1u64 << info.logical_processor_index;
    }

    Ok((mask != 0).then_some(mask))
}
