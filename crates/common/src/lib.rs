//! Shared foundational utilities for Rust System Optimizer:
//! error types, configuration persistence, application paths, structured logging,
//! and critical process protection guards.

pub mod config;
pub mod error;
pub mod logging;
pub mod paths;
pub mod protection;

pub use config::{
    AppConfig, AutoMemoryCleanSettings, DynamicSchedulerSettings, ProcessTablePreferences,
};
pub use error::{OptimizerError, Result};
pub use logging::{init_logging, LogGuard};
pub use paths::AppPaths;
pub use protection::{
    is_critical_pid, is_protected_process_name, validate_process_action, ProcessActionKind,
};
