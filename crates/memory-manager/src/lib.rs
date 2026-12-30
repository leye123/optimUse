//! System & process memory monitoring, safe manual working set trimming (`EmptyWorkingSet`),
//! and conservative hysteresis-based automatic memory cleaning.

pub mod auto_cleaner;
pub mod manager;

pub use auto_cleaner::AutoMemoryCleaner;
pub use manager::MemoryManager;
