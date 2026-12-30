//! CPU topology, processor group count, and CPU Sets (`GetSystemCpuSetInformation`)
//! with Intel/hybrid P-Core vs E-Core `EfficiencyClass` classification.

use windows::Win32::System::SystemInformation::{
    CpuSetInformation, GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
};

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{CpuCoreEfficiency, CpuSetInfo};

use crate::handle::map_win_error;

/// Returns the number of active Windows processor groups derived from `GetSystemCpuSetInformation`
/// (>= 1; > 1 on systems with > 64 logical CPUs).
pub fn active_processor_group_count(sets: &[CpuSetInfo]) -> u16 {
    sets.iter()
        .map(|s| s.group.saturating_add(1))
        .max()
        .unwrap_or(1)
        .max(1)
}

/// Queries all system CPU Sets via `GetSystemCpuSetInformation`.
///
/// Supports multi-group (>64 logical processors) topologies and distinguishes
/// P-Core (`Performance`) vs E-Core (`Efficiency`) whenever Windows reports distinct
/// `EfficiencyClass` values across cores.
pub fn query_system_cpu_sets() -> Result<Vec<CpuSetInfo>> {
    let mut required_len: u32 = 0;

    // SAFETY: Initial size-probe call with `None` buffer.
    let _ = unsafe { GetSystemCpuSetInformation(None, 0, &mut required_len, None, Some(0)) };
    if required_len == 0 {
        return Err(OptimizerError::UnsupportedOperation {
            api: "GetSystemCpuSetInformation".to_string(),
            reason: "OS returned 0 bytes for CPU Set topology".to_string(),
        });
    }

    let mut buffer = vec![0u8; required_len as usize];
    let mut returned_len: u32 = 0;

    // SAFETY: `buffer` has length `required_len`; pointer cast is valid for variable-length
    // `SYSTEM_CPU_SET_INFORMATION` records returned sequentially by Windows.
    let ok = unsafe {
        GetSystemCpuSetInformation(
            Some(buffer.as_mut_ptr() as *mut SYSTEM_CPU_SET_INFORMATION),
            required_len,
            &mut returned_len,
            None,
            Some(0),
        )
    };
    if !ok.as_bool() {
        return Err(map_win_error(
            "GetSystemCpuSetInformation",
            "system",
            windows::core::Error::from_thread(),
        ));
    }

    let mut raw_sets = Vec::new();
    let mut offset: usize = 0;
    let total = (returned_len as usize).min(buffer.len());

    while offset + core::mem::size_of::<u32>() * 2 <= total {
        // SAFETY: `offset` is bounded within `[0, total)` and each record starts with
        // valid `SYSTEM_CPU_SET_INFORMATION` header fields (`Size`, `Type`).
        let entry = unsafe {
            &*(buffer.as_ptr().add(offset) as *const SYSTEM_CPU_SET_INFORMATION)
        };
        let entry_size = entry.Size as usize;
        if entry_size == 0 || offset + entry_size > total {
            break;
        }

        if entry.Type == CpuSetInformation {
            // SAFETY: Union tag `entry.Type == CpuSetInformation` guarantees `Anonymous.CpuSet` is active.
            let cpu = unsafe { &entry.Anonymous.CpuSet };
            // SAFETY: `AllFlags` bitmask layout is defined by Win32 SDK (`Parked` = bit 0, `Allocated` = bit 1).
            let flags = unsafe { cpu.Anonymous1.AllFlags };
            let parked = (flags & 0x01) != 0;
            let allocated = (flags & 0x02) != 0;

            raw_sets.push(CpuSetInfo {
                id: cpu.Id,
                group: cpu.Group,
                logical_processor_index: cpu.LogicalProcessorIndex,
                core_index: cpu.CoreIndex,
                last_level_cache_index: cpu.LastLevelCacheIndex,
                numa_node_index: cpu.NumaNodeIndex,
                efficiency_class: cpu.EfficiencyClass,
                core_type: CpuCoreEfficiency::Standard,
                parked,
                allocated,
            });
        }

        offset += entry_size;
    }

    // Derive P-Core / E-Core classification if the processor reports multiple EfficiencyClass values.
    if let (Some(min_eff), Some(max_eff)) = (
        raw_sets.iter().map(|c| c.efficiency_class).min(),
        raw_sets.iter().map(|c| c.efficiency_class).max(),
    ) {
        if max_eff > min_eff {
            for cpu in &mut raw_sets {
                cpu.core_type = if cpu.efficiency_class == max_eff {
                    CpuCoreEfficiency::Performance
                } else {
                    CpuCoreEfficiency::Efficiency
                };
            }
        }
    }

    Ok(raw_sets)
}
