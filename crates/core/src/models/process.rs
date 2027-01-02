//! Process identity, metadata, priority class, CPU Sets, and delta update models.

use serde::{Deserialize, Serialize};

/// Unique process instance identifier pairing PID with OS creation timestamp
/// (100-nanosecond intervals since 1601-01-01 UTC, matching Windows `FILETIME`).
///
/// Prevents PID-reuse hazards across monitoring ticks, state restoration, and rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub creation_time_100ns: u64,
}

impl ProcessIdentity {
    pub fn new(pid: u32, creation_time_100ns: u64) -> Self {
        Self {
            pid,
            creation_time_100ns,
        }
    }
}

/// Windows process priority classes mapped to `SetPriorityClass` / `GetPriorityClass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriorityClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    RealTime,
}

impl PriorityClass {
    /// Returns true if setting this priority class carries system-freeze risk.
    pub fn is_dangerous(self) -> bool {
        matches!(self, Self::RealTime)
    }

    /// Conservative step-down used by dynamic background throttling.
    /// Never pushes a process below `BelowNormal` automatically (avoids starvation).
    pub fn conservative_throttle_target(self) -> Option<Self> {
        match self {
            Self::Normal => Some(Self::BelowNormal),
            Self::AboveNormal => Some(Self::Normal),
            Self::High => Some(Self::AboveNormal),
            Self::BelowNormal | Self::Idle | Self::RealTime => None,
        }
    }

    /// Win32 `PROCESS_CREATION_FLAGS` constant value.
    pub fn to_win32_raw(self) -> u32 {
        match self {
            Self::Idle => 0x0000_0040,        // IDLE_PRIORITY_CLASS
            Self::BelowNormal => 0x0000_4000, // BELOW_NORMAL_PRIORITY_CLASS
            Self::Normal => 0x0000_0020,      // NORMAL_PRIORITY_CLASS
            Self::AboveNormal => 0x0000_8000, // ABOVE_NORMAL_PRIORITY_CLASS
            Self::High => 0x0000_0080,        // HIGH_PRIORITY_CLASS
            Self::RealTime => 0x0000_0100,    // REALTIME_PRIORITY_CLASS
        }
    }

    /// Parses Win32 `GetPriorityClass` return value.
    pub fn from_win32_raw(raw: u32) -> Option<Self> {
        match raw {
            0x0000_0040 => Some(Self::Idle),
            0x0000_4000 => Some(Self::BelowNormal),
            0x0000_0020 => Some(Self::Normal),
            0x0000_8000 => Some(Self::AboveNormal),
            0x0000_0080 => Some(Self::High),
            0x0000_0100 => Some(Self::RealTime),
            _ => None,
        }
    }

    /// Human-readable label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::BelowNormal => "Below Normal",
            Self::Normal => "Normal",
            Self::AboveNormal => "Above Normal",
            Self::High => "High",
            Self::RealTime => "Real Time",
        }
    }
}

/// Logical CPU efficiency classification (P-Core vs E-Core on Intel hybrid / heterogeneous CPUs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuCoreEfficiency {
    Performance,
    Efficiency,
    Standard,
}

/// Information about a single Windows CPU Set reported by `GetSystemCpuSetInformation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuSetInfo {
    /// OS-assigned CPU Set ID passed to `SetProcessDefaultCpuSets`.
    pub id: u32,
    /// Processor group index (supports >64 logical processors cleanly).
    pub group: u16,
    /// Logical processor index within `group`.
    pub logical_processor_index: u8,
    /// Physical core index.
    pub core_index: u8,
    /// Last-level cache domain index.
    pub last_level_cache_index: u8,
    /// NUMA node index.
    pub numa_node_index: u8,
    /// Raw Windows `EfficiencyClass` (higher value = higher performance/power on Intel hybrid).
    pub efficiency_class: u8,
    /// Derived P-Core / E-Core / Standard classification.
    pub core_type: CpuCoreEfficiency,
    /// Whether the CPU is currently parked by power management.
    pub parked: bool,
    /// Whether the CPU is allocated to another process.
    pub allocated: bool,
}

/// Effective CPU assignment mechanism applied to a process.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuAffinityMode {
    /// No restriction applied (Windows schedules freely across all logical processors).
    #[default]
    Unrestricted,
    /// Modern multi-group Windows CPU Sets (`SetProcessDefaultCpuSets`).
    CpuSets,
    /// Fallback single-group (<64 CPU) legacy bitmask (`SetProcessAffinityMask`).
    LegacyAffinityFallback,
}

/// Process CPU affinity / CPU Sets representation supporting >64 logical processors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuAffinityInfo {
    /// Process default CPU Set IDs (`GetProcessDefaultCpuSets`). Empty = system default (all).
    pub cpu_set_ids: Vec<u32>,
    /// Legacy bitmask (`GetProcessAffinityMask`) for single-group compatibility.
    pub legacy_mask: Option<u64>,
    /// System affinity bitmask for the process's primary group.
    pub system_mask: Option<u64>,
    /// Whether modern CPU Sets API is actively governing this process.
    pub uses_cpu_sets: bool,
    /// Explicit effective mode distinguishing CPU Sets vs legacy affinity mask fallback.
    #[serde(default)]
    pub mode: CpuAffinityMode,
    /// Non-empty explanation when `SetProcessDefaultCpuSets` degraded to legacy affinity mask.
    #[serde(default)]
    pub fallback_reason: Option<String>,
}

/// Returns a sorted, deduplicated copy of CPU Set IDs for order-insensitive comparisons.
pub fn normalize_cpu_sets(ids: &[u32]) -> Vec<u32> {
    let mut out = ids.to_vec();
    out.sort_unstable();
    out.dedup();
    out
}

/// Order- and duplicate-insensitive comparison of two CPU Set ID slices.
pub fn cpu_sets_equal(a: &[u32], b: &[u32]) -> bool {
    normalize_cpu_sets(a) == normalize_cpu_sets(b)
}

/// High-level execution state of a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Running,
    Suspended,
    Terminated,
    Unknown,
}

/// Fine-grained outcome status for OS operations (distinguishes partial success, access denied, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationStatus {
    Success,
    PartialSuccess,
    Failed,
    Unsupported,
    AccessDenied,
    ProcessExited,
}

/// Detailed per-thread execution outcome for process suspend/resume operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadOperationResult {
    pub total_threads: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
    pub complete: bool,
    pub status: OperationStatus,
    pub error_summary: Option<String>,
}

/// Raw per-tick OS snapshot collected for one process by the platform layer.
#[derive(Debug, Clone)]
pub struct RawProcessSample {
    pub identity: ProcessIdentity,
    pub parent_pid: u32,
    pub name: String,
    pub exe_path: Option<String>,
    pub start_time_unix_ms: Option<i64>,
    pub kernel_time_100ns: u64,
    pub user_time_100ns: u64,
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub private_bytes: u64,
    pub pagefile_usage_bytes: u64,
    pub thread_count: u32,
    pub handle_count: u32,
    pub priority: Option<PriorityClass>,
    pub efficiency_mode: Option<bool>,
    pub cpu_sets: Vec<u32>,
    pub affinity_mask: Option<u64>,
    pub username: Option<String>,
    pub user_sid: Option<String>,
    pub session_id: Option<u32>,
    pub is_elevated: Option<bool>,
    pub is_critical: bool,
    pub access_limited: bool,
    pub status: ProcessStatus,
}

/// Full enriched process record exposed to rule engine, IPC, and GUI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub identity: ProcessIdentity,
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub exe_path: Option<String>,
    pub start_time_unix_ms: Option<i64>,
    /// CPU usage normalized across all logical processors (0.0 ..= 100.0).
    pub cpu_usage_normalized_pct: f32,
    /// CPU usage relative to a single logical processor (0.0 ..= 100.0 * logical_cpus).
    pub cpu_usage_single_core_pct: f32,
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub private_bytes: u64,
    pub pagefile_usage_bytes: u64,
    pub thread_count: u32,
    pub handle_count: u32,
    pub priority: Option<PriorityClass>,
    /// Whether Windows 10/11 EcoQoS Efficiency Mode (`ProcessPowerThrottling`) is active.
    #[serde(default)]
    pub efficiency_mode: Option<bool>,
    pub cpu_sets: Vec<u32>,
    pub affinity_mask: Option<u64>,
    pub username: Option<String>,
    #[serde(default)]
    pub user_sid: Option<String>,
    #[serde(default)]
    pub session_id: Option<u32>,
    pub is_elevated: Option<bool>,
    pub is_critical: bool,
    pub is_protected: bool,
    pub access_limited: bool,
    pub status: ProcessStatus,
    pub managed_by_rule: Option<String>,
    pub throttled_by_scheduler: bool,
}

/// Incremental delta update emitted to the GUI to avoid rebuilding full process tables every second.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessDeltaUpdate {
    pub updated: Vec<ProcessInfo>,
    pub removed: Vec<ProcessIdentity>,
    pub total_count: usize,
    pub timestamp_ms: i64,
    pub full_sync: bool,
}

/// Historical CPU & memory trend point for a single process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessHistoryPoint {
    pub timestamp_ms: i64,
    pub cpu_normalized_pct: f32,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

/// Extended details panel payload for a selected process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessDetail {
    pub info: ProcessInfo,
    pub cpu_history: Vec<ProcessHistoryPoint>,
    pub original_priority: Option<PriorityClass>,
    pub original_cpu_sets: Option<Vec<u32>>,
    pub matching_rule_ids: Vec<String>,
}
