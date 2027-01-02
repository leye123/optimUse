//! Platform abstraction traits decoupling core business logic from Win32 APIs for unit testing.

use optimizer_common::Result;

use crate::models::{
    CpuAffinityInfo, CpuSetInfo, DiskInfo, PowerPlanInfo, PriorityClass, ProcessIdentity,
    ProcessMemorySnapshot, RawProcessSample, SystemMemoryInfo, SystemStaticInfo,
    ThreadOperationResult,
};

/// Abstraction over OS process enumeration and mutation primitives.
pub trait ProcessPlatform: Send + Sync {
    /// Enumerates all running processes, returning raw point-in-time samples.
    fn enumerate_processes(&self) -> Result<Vec<RawProcessSample>>;

    /// Reads the current priority class of a process directly from the OS.
    fn get_priority(&self, identity: ProcessIdentity) -> Result<PriorityClass>;

    /// Sets the priority class and reads back OS state to verify the change.
    fn set_priority(&self, identity: ProcessIdentity, priority: PriorityClass)
        -> Result<PriorityClass>;

    /// Queries the process's CPU Sets and legacy affinity mask.
    fn get_cpu_affinity(&self, identity: ProcessIdentity) -> Result<CpuAffinityInfo>;

    /// Applies process default CPU Sets (falling back to affinity mask when CPU Sets unsupported)
    /// and verifies by reading back OS state.
    fn set_cpu_sets(&self, identity: ProcessIdentity, cpu_set_ids: &[u32]) -> Result<CpuAffinityInfo>;

    /// Reads whether Windows EcoQoS Efficiency Mode (`ProcessPowerThrottling`) is enabled.
    fn get_efficiency_mode(&self, _identity: ProcessIdentity) -> Result<bool> {
        Err(optimizer_common::OptimizerError::UnsupportedOperation {
            api: "GetProcessInformation(ProcessPowerThrottling)".to_string(),
            reason: "Efficiency mode query not implemented by this platform backend".to_string(),
        })
    }

    /// Enables or disables Windows EcoQoS Efficiency Mode and reads back OS state to verify.
    fn set_efficiency_mode(&self, _identity: ProcessIdentity, _enabled: bool) -> Result<bool> {
        Err(optimizer_common::OptimizerError::UnsupportedOperation {
            api: "SetProcessInformation(ProcessPowerThrottling)".to_string(),
            reason: "Efficiency mode control not implemented by this platform backend".to_string(),
        })
    }

    /// Terminates a non-critical process cleanly via `TerminateProcess`.
    fn terminate_process(&self, identity: ProcessIdentity) -> Result<()>;

    /// Suspends all accessible threads of a target process, returning detailed per-thread counts.
    fn suspend_process(&self, identity: ProcessIdentity) -> Result<ThreadOperationResult>;

    /// Resumes suspended threads of a target process, distinguishing already-running (skipped) threads.
    fn resume_process(&self, identity: ProcessIdentity) -> Result<ThreadOperationResult>;

    /// Opens the containing folder of the executable in Explorer (desktop context only).
    fn open_process_folder(&self, exe_path: &str) -> Result<()>;

    /// Returns the PID owning the active foreground window, if available in the current session.
    fn get_foreground_pid(&self) -> Option<u32>;

    /// Returns whether the current process is running with elevated administrator privileges.
    fn is_current_process_elevated(&self) -> bool;
}

/// Abstraction over OS system & process memory querying and working set trimming.
pub trait MemoryPlatform: Send + Sync {
    /// Queries system-wide memory counters (`GlobalMemoryStatusEx` + `GetPerformanceInfo`).
    fn query_system_memory(&self) -> Result<SystemMemoryInfo>;

    /// Queries detailed memory counters for a specific process (`GetProcessMemoryInfo`).
    fn query_process_memory(&self, identity: ProcessIdentity) -> Result<ProcessMemorySnapshot>;

    /// Calls `EmptyWorkingSet` on the target process.
    fn empty_working_set(&self, identity: ProcessIdentity) -> Result<()>;
}

/// Abstraction over host static topology, CPU sets, uptime, and disk metrics.
pub trait SystemPlatform: Send + Sync {
    /// Queries host OS version, CPU brand, logical core topology, and CPU Sets.
    fn query_static_info(&self) -> Result<SystemStaticInfo>;

    /// Queries all system CPU Sets (`GetSystemCpuSetInformation`).
    fn query_cpu_sets(&self) -> Result<Vec<CpuSetInfo>>;

    /// Returns system uptime in seconds (`GetTickCount64`).
    fn system_uptime_secs(&self) -> u64;

    /// Queries disk capacity and optional throughput statistics.
    fn query_disks(&self) -> Result<Vec<DiskInfo>>;
}

/// Abstraction over public Windows Power Management APIs (`Power*` functions in `powrprof`).
pub trait PowerPlatform: Send + Sync {
    /// Lists all installed Windows power schemes with active status.
    fn list_power_plans(&self) -> Result<Vec<PowerPlanInfo>>;

    /// Returns the GUID of the currently active Windows power scheme.
    fn get_active_power_plan(&self) -> Result<String>;

    /// Switches the active Windows power scheme by GUID and verifies activation.
    fn set_active_power_plan(&self, guid: &str) -> Result<String>;
}
