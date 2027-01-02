//! Performance modes, custom profiles, Windows power plans, and saved rollback state.

use serde::{Deserialize, Serialize};

use crate::models::process::{PriorityClass, ProcessIdentity};

/// Built-in and custom performance mode categories (Section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceModeKind {
    Normal,
    Performance,
    Game,
    Power,
    Custom,
}

/// Configurable performance mode profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerformanceProfile {
    pub id: String,
    pub name: String,
    pub kind: PerformanceModeKind,
    pub description: String,
    /// Target foreground/application process names boosted or pinned by this mode.
    pub target_processes: Vec<String>,
    /// Conservative priority applied to `target_processes` (RealTime disallowed automatically).
    pub target_priority: Option<PriorityClass>,
    /// Preferred CPU Set IDs for `target_processes` (e.g., P-Cores for games).
    pub target_cpu_sets: Option<Vec<u32>>,
    /// Explicit background apps to conservatively lower to BelowNormal while mode is active.
    pub background_throttle_processes: Vec<String>,
    /// Optional Windows Power Plan GUID to activate while mode is active.
    pub power_plan_guid: Option<String>,
    /// Restore confirmed software-applied settings when exiting mode or when target game exits.
    pub restore_on_exit: bool,
    /// Automatically activate this profile when any process in `target_processes` launches.
    pub auto_activate_on_process: bool,
    pub enabled: bool,
    pub builtin: bool,
}

impl PerformanceProfile {
    /// Default built-in profiles shipped out of the box.
    pub fn default_builtins() -> Vec<Self> {
        vec![
            Self {
                id: "normal".to_string(),
                name: "Normal Mode".to_string(),
                kind: PerformanceModeKind::Normal,
                description: "Standard Windows scheduling without performance overrides.".to_string(),
                target_processes: Vec::new(),
                target_priority: None,
                target_cpu_sets: None,
                background_throttle_processes: Vec::new(),
                power_plan_guid: None,
                restore_on_exit: true,
                auto_activate_on_process: false,
                enabled: true,
                builtin: true,
            },
            Self {
                id: "performance".to_string(),
                name: "Performance Mode".to_string(),
                kind: PerformanceModeKind::Performance,
                description: "Applies configured priority, CPU Sets, optional power plan, and background rules for designated workloads.".to_string(),
                target_processes: Vec::new(),
                target_priority: Some(PriorityClass::AboveNormal),
                target_cpu_sets: None,
                background_throttle_processes: Vec::new(),
                power_plan_guid: None,
                restore_on_exit: true,
                auto_activate_on_process: false,
                enabled: true,
                builtin: true,
            },
            Self {
                id: "game".to_string(),
                name: "Game Mode".to_string(),
                kind: PerformanceModeKind::Game,
                description: "Automatically detects configured game processes, applies saved CPU Sets/priority, conservatively manages selected background apps, and restores prior state on exit.".to_string(),
                target_processes: Vec::new(),
                target_priority: Some(PriorityClass::AboveNormal),
                target_cpu_sets: None,
                background_throttle_processes: Vec::new(),
                power_plan_guid: None,
                restore_on_exit: true,
                auto_activate_on_process: true,
                enabled: true,
                builtin: true,
            },
            Self {
                id: "power".to_string(),
                name: "Power Saver Mode".to_string(),
                kind: PerformanceModeKind::Power,
                description: "Switches to a configured Windows power plan via public Power Management APIs.".to_string(),
                target_processes: Vec::new(),
                target_priority: None,
                target_cpu_sets: None,
                background_throttle_processes: Vec::new(),
                power_plan_guid: None,
                restore_on_exit: true,
                auto_activate_on_process: false,
                enabled: true,
                builtin: true,
            },
        ]
    }
}

/// Windows Power Plan entry returned by `PowerEnumerate` / `PowerReadFriendlyName`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPlanInfo {
    pub guid: String,
    pub name: String,
    pub is_active: bool,
}

/// Persisted rollback snapshot for active Performance/Game mode power plan & mode restoration,
/// surviving unexpected service restarts or crashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeRollbackSnapshot {
    pub active_profile_id: String,
    pub previous_profile_id: Option<String>,
    pub previous_power_plan_guid: Option<String>,
}

/// Persisted rollback snapshot for a rule-triggered Windows power plan override.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePowerOverrideSnapshot {
    pub rule_id: String,
    pub previous_plan_guid: String,
    pub trigger_identity: ProcessIdentity,
}

/// Persisted snapshot of original process attributes before software modification,
/// enabling verified rollback and crash recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedProcessState {
    pub identity: ProcessIdentity,
    pub process_name: String,
    pub original_priority: Option<PriorityClass>,
    pub applied_priority: Option<PriorityClass>,
    pub original_cpu_sets: Option<Vec<u32>>,
    pub applied_cpu_sets: Option<Vec<u32>>,
    #[serde(default)]
    pub original_efficiency_mode: Option<bool>,
    #[serde(default)]
    pub applied_efficiency_mode: Option<bool>,
    /// Source identifier (e.g. `"manual"`, `"rule:<id>"`, `"scheduler"`, `"mode:<id>"`).
    pub source: String,
    pub saved_at_ms: i64,
}
