//! Documented public Windows PDH (Performance Data Helper) reader for read-only Standby List,
//! Modified Page List, and Free/Zero Page List byte statistics.
//!
//! Uses strictly documented public Win32 PDH APIs (`PdhOpenQueryW`, `PdhAddEnglishCounterW`,
//! `PdhCollectQueryData`, `PdhGetFormattedCounterValue`, `PdhCloseQuery`) — NO undocumented
//! `NtQuerySystemInformation` or `NtSetSystemInformation` calls.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use parking_lot::Mutex;
use windows::core::PCWSTR;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY,
};

const ERROR_SUCCESS: u32 = 0;

/// Read-only memory page-list breakdown obtained via documented Windows PDH English counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct PdhMemoryLists {
    pub standby_total_bytes: u64,
    pub standby_core_bytes: u64,
    pub standby_normal_bytes: u64,
    pub standby_reserve_bytes: u64,
    pub modified_page_list_bytes: u64,
    pub free_and_zero_bytes: u64,
}

/// Raw handle wrapper owning a PDH query; safely closed via `PdhCloseQuery` on Drop.
struct PdhMemoryReader {
    query: isize,
    c_standby_core: isize,
    c_standby_normal: isize,
    c_standby_reserve: isize,
    c_modified: isize,
    c_free_zero: isize,
}

impl Drop for PdhMemoryReader {
    fn drop(&mut self) {
        if self.query != 0 {
            // SAFETY: `self.query` is a valid PDH query handle opened via `PdhOpenQueryW`.
            let _ = unsafe { PdhCloseQuery(PDH_HQUERY(self.query as *mut core::ffi::c_void)) };
            self.query = 0;
        }
    }
}

impl PdhMemoryReader {
    fn try_new() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: `PdhOpenQueryW` initializes `query` for local live performance counters.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != ERROR_SUCCESS
            || query.is_invalid()
        {
            return None;
        }

        let mut reader = Self {
            query: query.0 as isize,
            c_standby_core: 0,
            c_standby_normal: 0,
            c_standby_reserve: 0,
            c_modified: 0,
            c_free_zero: 0,
        };

        reader.c_standby_core =
            add_english_counter(query, r"\Memory\Standby Cache Core Bytes")?;
        reader.c_standby_normal =
            add_english_counter(query, r"\Memory\Standby Cache Normal Priority Bytes")?;
        reader.c_standby_reserve =
            add_english_counter(query, r"\Memory\Standby Cache Reserve Bytes")?;
        reader.c_modified =
            add_english_counter(query, r"\Memory\Modified Page List Bytes")?;
        reader.c_free_zero =
            add_english_counter(query, r"\Memory\Free & Zero Page List Bytes")?;

        // Initial prime collection.
        // SAFETY: `query` is valid and owned by `reader`.
        if unsafe { PdhCollectQueryData(query) } != ERROR_SUCCESS {
            return None;
        }

        Some(reader)
    }

    fn collect(&self) -> Option<PdhMemoryLists> {
        let query = PDH_HQUERY(self.query as *mut core::ffi::c_void);
        // SAFETY: `query` is valid and serialized by the enclosing `Mutex`.
        if unsafe { PdhCollectQueryData(query) } != ERROR_SUCCESS {
            return None;
        }

        let standby_core = read_u64_counter(self.c_standby_core)?;
        let standby_normal = read_u64_counter(self.c_standby_normal)?;
        let standby_reserve = read_u64_counter(self.c_standby_reserve)?;
        let modified = read_u64_counter(self.c_modified)?;
        let free_zero = read_u64_counter(self.c_free_zero)?;

        let standby_total = standby_core
            .saturating_add(standby_normal)
            .saturating_add(standby_reserve);

        Some(PdhMemoryLists {
            standby_total_bytes: standby_total,
            standby_core_bytes: standby_core,
            standby_normal_bytes: standby_normal,
            standby_reserve_bytes: standby_reserve,
            modified_page_list_bytes: modified,
            free_and_zero_bytes: free_zero,
        })
    }
}

fn add_english_counter(query: PDH_HQUERY, path: &str) -> Option<isize> {
    let wide: Vec<u16> = OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut counter = PDH_HCOUNTER::default();
    // SAFETY: `query` is valid and `wide` is null-terminated UTF-16.
    let status = unsafe { PdhAddEnglishCounterW(query, PCWSTR(wide.as_ptr()), 0, &mut counter) };
    if status == ERROR_SUCCESS && !counter.is_invalid() {
        Some(counter.0 as isize)
    } else {
        None
    }
}

fn read_u64_counter(raw_counter: isize) -> Option<u64> {
    let counter = PDH_HCOUNTER(raw_counter as *mut core::ffi::c_void);
    let mut val = PDH_FMT_COUNTERVALUE::default();
    // SAFETY: `counter` belongs to the active PDH query; `PDH_FMT_LARGE` writes `Anonymous.largeValue`.
    let status = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_LARGE, None, &mut val) };
    if status != ERROR_SUCCESS {
        return None;
    }
    // SAFETY: `PDH_FMT_LARGE` guarantees `val.Anonymous.largeValue` is the active union field.
    let signed = unsafe { val.Anonymous.largeValue };
    Some(signed.max(0) as u64)
}

static PDH_READER: OnceLock<Mutex<Option<PdhMemoryReader>>> = OnceLock::new();

/// Queries documented Windows PDH Standby/Modified/Free memory counters.
/// Gracefully returns `None` if Windows Performance Counters are unavailable on the host.
pub fn query_pdh_memory_lists() -> Option<PdhMemoryLists> {
    let mutex = PDH_READER.get_or_init(|| Mutex::new(PdhMemoryReader::try_new()));
    let guard = mutex.lock();
    guard.as_ref().and_then(PdhMemoryReader::collect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_windows_pdh_standby_memory_lists_are_readable() {
        if let Some(lists) = query_pdh_memory_lists() {
            assert_eq!(
                lists.standby_total_bytes,
                lists
                    .standby_core_bytes
                    .saturating_add(lists.standby_normal_bytes)
                    .saturating_add(lists.standby_reserve_bytes)
            );
            // Any live Windows desktop has non-zero standby or free+zero memory.
            assert!(lists.standby_total_bytes > 0 || lists.free_and_zero_bytes > 0);
        }
    }
}
