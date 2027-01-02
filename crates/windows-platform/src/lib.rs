//! Native Windows 10/11 x64 Win32 API implementation of the platform traits.
//!
//! Uses only documented public Win32 APIs via the official `windows` crate:
//! - Process enumeration: `CreateToolhelp32Snapshot`, `Process32FirstW`, `Process32NextW`,
//!   `OpenProcess`, `QueryFullProcessImageNameW`, `GetProcessTimes`, `GetProcessMemoryInfo`,
//!   `GetProcessHandleCount`, `GetPriorityClass`, `IsProcessCritical`, `OpenProcessToken`,
//!   `GetTokenInformation`, `LookupAccountSidW`.
//! - Priority & affinity: `SetPriorityClass`, `GetSystemCpuSetInformation`,
//!   `GetProcessDefaultCpuSets`, `SetProcessDefaultCpuSets`, `GetProcessAffinityMask`,
//!   `SetProcessAffinityMask`.
//! - Memory: `GlobalMemoryStatusEx`, `GetPerformanceInfo`, `GetProcessMemoryInfo`, `EmptyWorkingSet`.
//! - Power plans: `PowerEnumerate`, `PowerGetActiveScheme`, `PowerSetActiveScheme`,
//!   `PowerReadFriendlyName`.
//!
//! All kernel handles are wrapped in RAII `OwnedHandle` guards and closed deterministically.

pub mod cpu;
pub mod handle;
pub mod memory;
pub mod process;
pub mod system;

use optimizer_common::Result;
use optimizer_core::{
    CpuAffinityInfo, CpuSetInfo, DiskInfo, MemoryPlatform, PowerPlanInfo, PowerPlatform,
    PriorityClass, ProcessIdentity, ProcessMemorySnapshot, ProcessPlatform, RawProcessSample,
    SystemMemoryInfo, SystemPlatform, SystemStaticInfo, ThreadOperationResult,
};

/// Concrete Windows Win32 implementation of all platform abstraction traits.
#[derive(Debug, Default, Clone)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl ProcessPlatform for WindowsPlatform {
    fn enumerate_processes(&self) -> Result<Vec<RawProcessSample>> {
        process::enumerate::enumerate_processes()
    }

    fn get_priority(&self, identity: ProcessIdentity) -> Result<PriorityClass> {
        process::priority::get_priority(identity)
    }

    fn set_priority(
        &self,
        identity: ProcessIdentity,
        priority: PriorityClass,
    ) -> Result<PriorityClass> {
        process::priority::set_priority(identity, priority)
    }

    fn get_cpu_affinity(&self, identity: ProcessIdentity) -> Result<CpuAffinityInfo> {
        process::affinity::get_process_cpu_affinity(identity)
    }

    fn set_cpu_sets(
        &self,
        identity: ProcessIdentity,
        cpu_set_ids: &[u32],
    ) -> Result<CpuAffinityInfo> {
        process::affinity::set_process_cpu_sets(identity, cpu_set_ids)
    }

    fn get_efficiency_mode(&self, identity: ProcessIdentity) -> Result<bool> {
        process::efficiency::get_efficiency_mode(identity)
    }

    fn set_efficiency_mode(&self, identity: ProcessIdentity, enabled: bool) -> Result<bool> {
        process::efficiency::set_efficiency_mode(identity, enabled)
    }

    fn terminate_process(&self, identity: ProcessIdentity) -> Result<()> {
        process::control::terminate_process(identity)
    }

    fn suspend_process(&self, identity: ProcessIdentity) -> Result<ThreadOperationResult> {
        process::control::suspend_process(identity)
    }

    fn resume_process(&self, identity: ProcessIdentity) -> Result<ThreadOperationResult> {
        process::control::resume_process(identity)
    }

    fn open_process_folder(&self, exe_path: &str) -> Result<()> {
        process::control::open_process_folder(exe_path)
    }

    fn get_foreground_pid(&self) -> Option<u32> {
        process::control::get_foreground_pid()
    }

    fn is_current_process_elevated(&self) -> bool {
        process::control::is_current_process_elevated()
    }
}

impl MemoryPlatform for WindowsPlatform {
    fn query_system_memory(&self) -> Result<SystemMemoryInfo> {
        memory::system_mem::query_system_memory()
    }

    fn query_process_memory(&self, identity: ProcessIdentity) -> Result<ProcessMemorySnapshot> {
        memory::process_mem::query_process_memory(identity)
    }

    fn empty_working_set(&self, identity: ProcessIdentity) -> Result<()> {
        memory::working_set::empty_working_set(identity)
    }
}

impl SystemPlatform for WindowsPlatform {
    fn query_static_info(&self) -> Result<SystemStaticInfo> {
        system::query_static_info()
    }

    fn query_cpu_sets(&self) -> Result<Vec<CpuSetInfo>> {
        cpu::query_system_cpu_sets()
    }

    fn system_uptime_secs(&self) -> u64 {
        system::system_uptime_secs()
    }

    fn query_disks(&self) -> Result<Vec<DiskInfo>> {
        system::query_disks()
    }
}

impl PowerPlatform for WindowsPlatform {
    fn list_power_plans(&self) -> Result<Vec<PowerPlanInfo>> {
        system::list_power_plans()
    }

    fn get_active_power_plan(&self) -> Result<String> {
        system::get_active_power_plan()
    }

    fn set_active_power_plan(&self, guid: &str) -> Result<String> {
        system::set_active_power_plan(guid)
    }
}
