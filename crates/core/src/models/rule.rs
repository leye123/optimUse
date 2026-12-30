//! Process automation rule definitions, matching modes, conditions, and conflicts.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::models::process::PriorityClass;

/// How a rule identifies matching target processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchingMode {
    /// Case-insensitive exact process image name (default, safest).
    ExactName,
    /// Case-insensitive exact full executable file path.
    FullPath,
    /// Explicit glob wildcard (`*`, `?`) against process name or full path.
    /// Rejects overly broad patterns such as `*` or `*.exe` to prevent mass unintended matches.
    Wildcard,
    /// Matches exact child process name whose parent process name also matches `parent_process_name`.
    ParentChild,
}

impl Default for MatchingMode {
    fn default() -> Self {
        Self::ExactName
    }
}

/// Optional conditional trigger constraints before a rule executes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuleCondition {
    /// Only trigger when process normalized CPU % is >= this value.
    pub min_cpu_pct: Option<f32>,
    /// Only trigger when process working set MiB is >= this value.
    pub min_memory_mb: Option<u64>,
    /// Minimum sustained duration (seconds) the condition must hold.
    pub duration_secs: u64,
    /// Only trigger when the process is not the active foreground window.
    pub only_when_background: bool,
}

/// Persistent process automation rule (Section 4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessRule {
    pub rule_id: String,
    pub rule_name: String,
    pub enabled: bool,
    pub process_name: String,
    pub executable_path: Option<String>,
    pub parent_process_name: Option<String>,
    pub matching_mode: MatchingMode,
    pub priority: Option<PriorityClass>,
    pub cpu_sets: Option<Vec<u32>>,
    pub memory_cleaning_enabled: bool,
    pub power_plan_guid: Option<String>,
    pub restore_on_exit: bool,
    pub condition: RuleCondition,
    pub cooldown_secs: u64,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProcessRule {
    /// Creates a new enabled rule with an auto-generated UUID and timestamps.
    pub fn new(rule_name: impl Into<String>, process_name: impl Into<String>) -> Self {
        let now = chrono::Utc::now().timestamp_millis();
        Self {
            rule_id: Uuid::new_v4().to_string(),
            rule_name: rule_name.into(),
            enabled: true,
            process_name: process_name.into(),
            executable_path: None,
            parent_process_name: None,
            matching_mode: MatchingMode::ExactName,
            priority: None,
            cpu_sets: None,
            memory_cleaning_enabled: false,
            power_plan_guid: None,
            restore_on_exit: false,
            condition: RuleCondition::default(),
            cooldown_secs: 10,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Conflict detected between two enabled rules targeting overlapping processes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleConflict {
    pub rule_a_id: String,
    pub rule_a_name: String,
    pub rule_b_id: String,
    pub rule_b_name: String,
    pub reason: String,
}

/// Resource metric monitored by a Watchdog rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogMetric {
    /// Process normalized CPU usage percentage (0..100).
    CpuNormalizedPct,
    /// Process resident Working Set size in MiB.
    WorkingSetMb,
}

/// Action performed when a Watchdog rule triggers after sustained duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchdogAction {
    /// Record audit log and emit desktop notification only (non-invasive).
    NotifyOnly,
    /// Trim process working set via documented `EmptyWorkingSet` + notify.
    EmptyWorkingSet,
    /// Conservatively step down priority to `BelowNormal` + notify.
    LowerPriority,
    /// Trim working set AND conservatively step down priority + notify.
    CleanAndLowerPriority,
}

/// Persistent Watchdog rule firing alerts or conservative remediation when CPU/Memory exceeds thresholds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchdogRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Exact process name (case-insensitive) or `"*"` for all non-protected user processes.
    pub process_name: String,
    pub metric: WatchdogMetric,
    /// Threshold value (% for `CpuNormalizedPct`, MiB for `WorkingSetMb`).
    pub threshold: f64,
    /// Sustained duration (seconds) the metric must stay >= threshold before triggering.
    pub duration_secs: u64,
    /// Per-process cooldown (seconds) before re-triggering.
    pub cooldown_secs: u64,
    pub action: WatchdogAction,
    pub created_at: i64,
    pub updated_at: i64,
}

impl WatchdogRule {
    pub fn new(
        name: impl Into<String>,
        process_name: impl Into<String>,
        metric: WatchdogMetric,
        threshold: f64,
        action: WatchdogAction,
    ) -> Self {
        let now = chrono::Utc::now().timestamp_millis();
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            enabled: true,
            process_name: process_name.into(),
            metric,
            threshold,
            duration_secs: 10,
            cooldown_secs: 60,
            action,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Live alert event emitted whenever a Watchdog rule fires.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogAlertEvent {
    pub id: String,
    pub rule_id: String,
    pub rule_name: String,
    pub pid: u32,
    pub process_name: String,
    pub metric: WatchdogMetric,
    pub observed_value: f64,
    pub threshold: f64,
    pub action: WatchdogAction,
    pub action_result: String,
    pub success: bool,
    pub timestamp_ms: i64,
}
