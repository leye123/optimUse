//! System and per-process memory models with strict separation of Windows memory metrics.

use serde::{Deserialize, Serialize};

use crate::models::process::ProcessIdentity;

/// Standard transparency notice attached to every working set clean operation.
pub const WORKING_SET_CLEAN_NOTICE: &str =
    "Trimming a process working set moves pages to the standby/modified lists via EmptyWorkingSet. \
     It does not fix application memory leaks or permanently free committed virtual memory, and \
     subsequent accesses may incur soft page faults and reload latency.";

/// System-wide memory metrics collected strictly through public Windows APIs
/// (`GlobalMemoryStatusEx` and `GetPerformanceInfo`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemMemoryInfo {
    /// Total physical RAM installed and usable by Windows (bytes).
    pub total_physical_bytes: u64,
    /// Physical RAM currently in use (`total - available`) (bytes).
    pub used_physical_bytes: u64,
    /// Physical RAM immediately available for allocation (Free + Zero + Standby) (bytes).
    pub available_physical_bytes: u64,
    /// Memory load percentage reported by Windows (`dwMemoryLoad` or computed ratio).
    pub memory_load_pct: f32,
    /// Current system-wide committed virtual memory (`CommitTotal * PageSize`).
    pub commit_total_bytes: u64,
    /// Maximum system-wide commit limit (`CommitLimit * PageSize`).
    pub commit_limit_bytes: u64,
    /// Peak system-wide commit since boot (`CommitPeak * PageSize`).
    pub commit_peak_bytes: u64,
    /// Total pagefile + physical commit backing capacity from `ullTotalPageFile`.
    pub pagefile_total_bytes: u64,
    /// Available pagefile backing (`ullAvailPageFile`).
    pub pagefile_available_bytes: u64,
    /// Used pagefile backing (`pagefile_total - pagefile_available`).
    pub pagefile_used_bytes: u64,
    /// System file cache size (`SystemCache * PageSize` from `GetPerformanceInfo`).
    pub system_cache_bytes: u64,
    /// Total kernel memory (`KernelTotal * PageSize`).
    pub kernel_total_bytes: u64,
    /// Kernel paged pool (`KernelPaged * PageSize`).
    pub kernel_paged_bytes: u64,
    /// Kernel non-paged pool (`KernelNonpaged * PageSize`).
    pub kernel_nonpaged_bytes: u64,
    /// OS memory page size (typically 4096 bytes).
    pub page_size_bytes: u64,
    /// Standby list total size (Core + Normal + Reserve) from documented Windows PDH counters.
    pub standby_bytes: Option<u64>,
    #[serde(default)]
    pub standby_core_bytes: Option<u64>,
    #[serde(default)]
    pub standby_normal_bytes: Option<u64>,
    #[serde(default)]
    pub standby_reserve_bytes: Option<u64>,
    #[serde(default)]
    pub modified_page_list_bytes: Option<u64>,
    #[serde(default)]
    pub free_and_zero_bytes: Option<u64>,
    /// UTC timestamp in milliseconds.
    pub timestamp_ms: i64,
}

/// Detailed memory counters for a single process from `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProcessMemorySnapshot {
    pub identity: ProcessIdentity,
    pub name: String,
    /// Current resident Working Set size (shared + private pages).
    pub working_set_bytes: u64,
    /// Peak Working Set size.
    pub peak_working_set_bytes: u64,
    /// Private committed bytes (`PrivateUsage`).
    pub private_bytes: u64,
    /// Commit charge attributed to pagefile (`PagefileUsage`).
    pub pagefile_usage_bytes: u64,
    /// Paged kernel pool quota usage.
    pub quota_paged_pool_usage: u64,
    /// Non-paged kernel pool quota usage.
    pub quota_nonpaged_pool_usage: u64,
    /// Cumulative page fault count.
    pub page_fault_count: u32,
}

/// Result of a manual or automatic `EmptyWorkingSet` operation with before/after measurements.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkingSetCleanResult {
    pub pid: u32,
    pub process_name: String,
    pub before_working_set_bytes: u64,
    pub after_working_set_bytes: u64,
    /// Signed delta (`before - after`): positive means working set shrank.
    pub reclaimed_working_set_bytes: i64,
    pub before_private_bytes: u64,
    pub after_private_bytes: u64,
    pub success: bool,
    pub error: Option<String>,
    pub automatic: bool,
    pub timestamp_ms: i64,
    pub notice: String,
}

/// Reserved capability descriptor for future experimental memory modules
/// (Standby List inspection, System Working Set stats, Memory Pressure analysis).
/// Undocumented native APIs like `NtSetSystemInformation` are strictly disabled in v1.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvancedMemoryCapabilities {
    pub standby_list_inspection_available: bool,
    pub system_cache_management_available: bool,
    pub memory_pressure_analysis_available: bool,
    pub experimental_native_api_enabled: bool,
    pub notes: String,
}

impl Default for AdvancedMemoryCapabilities {
    fn default() -> Self {
        Self {
            standby_list_inspection_available: false,
            system_cache_management_available: false,
            memory_pressure_analysis_available: true,
            experimental_native_api_enabled: false,
            notes: "v1 uses only documented public Win32 APIs (GlobalMemoryStatusEx, GetPerformanceInfo, GetProcessMemoryInfo, EmptyWorkingSet). Undocumented native memory list purging is intentionally disabled.".to_string(),
        }
    }
}

/// Aggregated result of a bulk working set clean across all eligible non-protected user processes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkWorkingSetCleanResult {
    pub attempted_count: usize,
    pub cleaned_count: usize,
    pub skipped_count: usize,
    pub failed_count: usize,
    pub total_before_working_set_bytes: u64,
    pub total_after_working_set_bytes: u64,
    pub total_reclaimed_working_set_bytes: i64,
    pub system_before_used_bytes: u64,
    pub system_after_used_bytes: u64,
    pub system_before_load_pct: f32,
    pub system_after_load_pct: f32,
    pub timestamp_ms: i64,
    pub notice: String,
    pub top_reclaimed: Vec<WorkingSetCleanResult>,
}

/// Follow-up assessment verdict measured ~15s after `EmptyWorkingSet` to evaluate whether
/// trimmed working set pages stayed reclaimed or immediately rebounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanEffectivenessVerdict {
    Pending,
    Effective,
    PartialRebound,
    HighRebound,
    ProcessExited,
}

/// Effectiveness & rebound measurement for a working set cleaning event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryCleanEffectiveness {
    pub id: String,
    pub pid: u32,
    pub process_name: String,
    pub automatic: bool,
    pub cleaned_at_ms: i64,
    pub before_ws_bytes: u64,
    pub after_ws_bytes: u64,
    pub immediate_reclaimed_bytes: i64,
    pub followup_ws_bytes: Option<u64>,
    pub rebound_bytes: Option<i64>,
    pub rebound_pct: Option<f32>,
    pub net_retained_bytes: Option<i64>,
    pub evaluated_at_ms: Option<i64>,
    pub verdict: CleanEffectivenessVerdict,
}

/// Historical system memory point for charts and SQLite persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryHistoryPoint {
    pub timestamp_ms: i64,
    pub total_physical_bytes: u64,
    pub used_physical_bytes: u64,
    pub available_physical_bytes: u64,
    pub memory_load_pct: f32,
    pub commit_total_bytes: u64,
    pub system_cache_bytes: u64,
}
