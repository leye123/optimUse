//! Unified system snapshot, CPU topology, per-core usage, and disk statistics models.

use serde::{Deserialize, Serialize};

use crate::models::memory::SystemMemoryInfo;
use crate::models::process::{CpuCoreEfficiency, CpuSetInfo};

/// Mostly static host hardware & OS metadata queried at startup and on topology changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemStaticInfo {
    pub os_name: String,
    pub os_version: String,
    pub os_build: String,
    pub architecture: String,
    pub hostname: String,
    pub cpu_brand: String,
    pub physical_core_count: u32,
    pub logical_processor_count: u32,
    pub processor_group_count: u16,
    pub has_hybrid_cores: bool,
    pub cpu_sets_supported: bool,
    pub cpu_sets: Vec<CpuSetInfo>,
}

/// Real-time utilization for a single logical CPU core.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreUsage {
    pub logical_index: u32,
    pub group: u16,
    pub usage_pct: f32,
    pub frequency_mhz: u64,
    pub core_type: CpuCoreEfficiency,
}

/// Logical volume / disk space and throughput statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskInfo {
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub usage_pct: f32,
    pub read_bytes_per_sec: Option<u64>,
    pub written_bytes_per_sec: Option<u64>,
}

/// Lightweight summary row for Dashboard top-consumers panels.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopProcessSummary {
    pub pid: u32,
    pub name: String,
    pub cpu_usage_pct: f32,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

/// Unified point-in-time system snapshot model (Section 4.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemSnapshot {
    pub timestamp_ms: i64,
    pub total_cpu_usage_pct: f32,
    pub cpu_frequency_mhz: u64,
    pub per_core_usage: Vec<CoreUsage>,
    pub memory: SystemMemoryInfo,
    pub disks: Vec<DiskInfo>,
    pub total_disk_usage_pct: f32,
    pub process_count: usize,
    pub uptime_secs: u64,
    pub active_performance_mode: String,
    pub rules_auto_apply: bool,
    pub dynamic_scheduler_enabled: bool,
    pub dynamic_scheduler_dry_run: bool,
    pub auto_memory_clean_enabled: bool,
    pub top_cpu_processes: Vec<TopProcessSummary>,
    pub top_memory_processes: Vec<TopProcessSummary>,
}

/// Compact historical system sample stored in SQLite `system_history`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemHistoryPoint {
    pub timestamp_ms: i64,
    pub cpu_usage_pct: f32,
    pub memory_usage_pct: f32,
    pub disk_usage_pct: f32,
    pub process_count: u32,
}
