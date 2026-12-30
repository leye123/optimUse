//! Independent automation rule engine, ProBalance-inspired dynamic CPU load scheduler executor,
//! and Performance / Game / Power Mode coordinator.

pub mod engine;
pub mod performance_mode;
pub mod watchdog;

pub use engine::RuleEngine;
pub use performance_mode::PerformanceModeController;
pub use watchdog::WatchdogExecutor;
