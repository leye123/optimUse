//! Core domain models, platform abstraction traits, events, rule matching,
//! and the independent dynamic CPU scheduler state machine.

pub mod events;
pub mod models;
pub mod rules;
pub mod scheduler;
pub mod traits;

pub use events::SystemEvent;
pub use models::*;
pub use rules::watchdog::{validate_watchdog_rule, WatchdogEvaluator, WatchdogTrigger};
pub use rules::{detect_rule_conflicts, find_matching_rules, matches_rule};
pub use scheduler::{
    DynamicCpuScheduler, DynamicSchedulerSnapshot, SchedulerAction, SchedulerProcessSample,
    SchedulerProcessState,
};
pub use traits::{MemoryPlatform, PowerPlatform, ProcessPlatform, SystemPlatform};
