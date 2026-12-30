//! Stateful process monitoring, PID+creation-time CPU utilization tracking,
//! incremental delta updates, safety-guarded process control, and rollback management.

pub mod cpu_calc;
pub mod manager;

pub use cpu_calc::{CpuSampleResult, ProcessCpuTracker};
pub use manager::ProcessManager;
