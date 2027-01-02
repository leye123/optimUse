//! Shared foundational utilities for Rust System Optimizer:
//! error types, configuration persistence, application paths, structured logging,
//! and critical process protection guards.

pub mod clock;
pub mod config;
pub mod error;
pub mod logging;
pub mod paths;
pub mod protection;

pub use clock::{utc_now_ms, MonotonicClock};
pub use config::{
    is_valid_github_repo, AppConfig, AutoMemoryCleanScope, AutoMemoryCleanSettings,
    DynamicSchedulerSettings, ProcessTablePreferences, UpdateSettings, DEFAULT_UPDATE_GITHUB_REPO,
};
pub use error::{OptimizerError, Result};
pub use logging::{
    cleanup_old_log_files, init_logging, install_panic_hook, update_log_level, LogGuard,
};
pub use paths::AppPaths;
pub use protection::{
    is_critical_pid, is_protected_process_name, validate_process_action, ProcessActionKind,
};
