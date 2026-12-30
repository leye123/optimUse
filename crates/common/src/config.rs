//! Persistent application configuration with schema versioning, clamping, and atomic writes.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{OptimizerError, Result};

/// Current configuration file schema version.
pub const CURRENT_CONFIG_VERSION: u32 = 1;

/// Default GitHub repository (`owner/repo`) queried for opt-in online release checks.
pub const DEFAULT_UPDATE_GITHUB_REPO: &str = "leye123/optimUse";

/// Configuration for opt-in online update checking via GitHub Releases.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UpdateSettings {
    /// Automatically check GitHub Releases shortly after GUI startup.
    /// Defaults to `false` to strictly honor the default-offline privacy guarantee.
    pub auto_check_on_startup: bool,
    /// Include GitHub pre-release versions (e.g. `v0.2.0-rc.1`) when checking updates.
    pub include_prereleases: bool,
    /// Target GitHub repository in `owner/repo` format.
    pub github_repo: String,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check_on_startup: false,
            include_prereleases: false,
            github_repo: DEFAULT_UPDATE_GITHUB_REPO.to_string(),
        }
    }
}

/// Validates that a GitHub repository string is strictly `owner/repo` with safe characters.
pub fn is_valid_github_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && !s.contains("..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    };
    valid_seg(owner) && valid_seg(name)
}

/// Configuration for the ProBalance-inspired dynamic CPU scheduler.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DynamicSchedulerSettings {
    /// Master enable switch (disabled by default until user reviews Dry Run).
    pub enabled: bool,
    /// When true, records would-be actions without modifying process priority.
    pub dry_run: bool,
    /// System total CPU threshold (%) to enter high-load observation.
    pub system_cpu_high_pct: f32,
    /// Duration (seconds) system CPU must remain high before throttling candidates.
    pub system_high_duration_secs: u64,
    /// Per-process normalized CPU threshold (%) to consider a background process heavy.
    pub process_cpu_high_pct: f32,
    /// Duration (seconds) a process must stay above `process_cpu_high_pct` while system is loaded.
    pub process_high_duration_secs: u64,
    /// System total CPU threshold (%) below which throttled processes begin recovery (hysteresis).
    pub system_cpu_restore_pct: f32,
    /// Duration (seconds) system CPU must stay below `system_cpu_restore_pct` before restoring.
    pub restore_duration_secs: u64,
    /// Cooldown (seconds) before the same process may be throttled again after restoration.
    pub cooldown_secs: u64,
    /// Never throttle the process owning the active foreground window.
    pub protect_foreground: bool,
    /// User-configured process names excluded from dynamic throttling (case-insensitive).
    pub whitelist: Vec<String>,
}

impl Default for DynamicSchedulerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            dry_run: true,
            system_cpu_high_pct: 85.0,
            system_high_duration_secs: 5,
            process_cpu_high_pct: 20.0,
            process_high_duration_secs: 10,
            system_cpu_restore_pct: 65.0,
            restore_duration_secs: 10,
            cooldown_secs: 30,
            protect_foreground: true,
            whitelist: vec![
                "explorer.exe".to_string(),
                "obs64.exe".to_string(),
                "discord.exe".to_string(),
            ],
        }
    }
}

/// Target process selection scope for automatic working set memory cleaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoMemoryCleanScope {
    /// Automatically trim all eligible non-protected, non-excluded interactive user processes
    /// (matching the One-Click Bulk User Process Working Set Cleaning behavior).
    #[default]
    AllUserProcesses,
    /// Trim strictly processes explicitly listed in `allowed_processes`.
    AllowlistOnly,
}

/// Configuration for automatic working set memory cleaning.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AutoMemoryCleanSettings {
    /// Master switch — OFF by default for conservative safety.
    pub enabled: bool,
    /// Target selection mode: defaults to bulk cleaning all non-protected user processes.
    pub clean_scope: AutoMemoryCleanScope,
    /// Minimum process working set (MiB) required before automatic trimming is attempted.
    pub min_working_set_mb: u64,
    /// System physical memory load threshold (%) required to trigger cleaning.
    pub memory_threshold_pct: f32,
    /// Hysteresis drop (%) below threshold required to reset the sustained high-memory state.
    pub hysteresis_pct: f32,
    /// Sustained duration (seconds) memory load must stay above threshold before cleaning.
    pub duration_secs: u64,
    /// Minimum interval (seconds) between automatic cleaning cycles.
    pub interval_secs: u64,
    /// Also allow triggering if available physical memory drops below this MiB value.
    pub min_available_mb: u64,
    /// Per-process cooldown (seconds) between automatic working set trims.
    pub cooldown_secs: u64,
    /// Explicit process names allowed when `clean_scope == AllowlistOnly`.
    pub allowed_processes: Vec<String>,
    /// Processes explicitly excluded under all cleaning scopes.
    pub excluded_processes: Vec<String>,
}

impl Default for AutoMemoryCleanSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            clean_scope: AutoMemoryCleanScope::AllUserProcesses,
            min_working_set_mb: 16,
            memory_threshold_pct: 85.0,
            hysteresis_pct: 5.0,
            duration_secs: 15,
            interval_secs: 300,
            min_available_mb: 1024,
            cooldown_secs: 120,
            allowed_processes: Vec::new(),
            excluded_processes: vec![
                "sqlservr.exe".to_string(),
                "postgres.exe".to_string(),
                "mysqld.exe".to_string(),
            ],
        }
    }
}

/// Persisted UI preferences for the Processes high-density table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProcessTablePreferences {
    pub visible_columns: Vec<String>,
    pub sort_column: String,
    pub sort_order: String,
    pub filter_mode: String,
    pub column_widths: std::collections::HashMap<String, u32>,
}

impl Default for ProcessTablePreferences {
    fn default() -> Self {
        Self {
            visible_columns: vec![
                "working_set".to_string(),
                "private_bytes".to_string(),
                "threads".to_string(),
                "handles".to_string(),
                "priority".to_string(),
                "cpu_sets".to_string(),
                "status".to_string(),
            ],
            sort_column: "cpu_usage_normalized_pct".to_string(),
            sort_order: "descend".to_string(),
            filter_mode: "all".to_string(),
            column_widths: std::collections::HashMap::new(),
        }
    }
}

/// Top-level application settings persisted to JSON and synchronized with SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub language: String,
    pub theme: String,
    pub start_with_windows: bool,
    pub minimize_to_tray: bool,
    pub stop_service_on_exit: bool,
    pub process_refresh_interval_ms: u64,
    pub system_refresh_interval_ms: u64,
    pub history_retention_days: u32,
    pub log_level: String,
    pub rules_auto_apply: bool,
    pub active_performance_mode: String,
    pub dynamic_scheduler: DynamicSchedulerSettings,
    pub auto_memory_clean: AutoMemoryCleanSettings,
    pub process_table: ProcessTablePreferences,
    pub updates: UpdateSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CURRENT_CONFIG_VERSION,
            language: "zh-CN".to_string(),
            theme: "dark".to_string(),
            start_with_windows: false,
            minimize_to_tray: true,
            stop_service_on_exit: false,
            process_refresh_interval_ms: 1000,
            system_refresh_interval_ms: 1000,
            history_retention_days: 14,
            log_level: "info".to_string(),
            rules_auto_apply: true,
            active_performance_mode: "normal".to_string(),
            dynamic_scheduler: DynamicSchedulerSettings::default(),
            auto_memory_clean: AutoMemoryCleanSettings::default(),
            process_table: ProcessTablePreferences::default(),
            updates: UpdateSettings::default(),
        }
    }
}

impl AppConfig {
    /// Clamps and sanitizes numeric ranges and enum strings to safe operational bounds.
    pub fn normalize(&mut self) {
        self.version = CURRENT_CONFIG_VERSION;
        if self.language != "zh-CN" && self.language != "en-US" {
            self.language = "zh-CN".to_string();
        }
        if self.theme != "dark" && self.theme != "light" {
            self.theme = "dark".to_string();
        }
        self.process_refresh_interval_ms = self.process_refresh_interval_ms.clamp(250, 10_000);
        self.system_refresh_interval_ms = self.system_refresh_interval_ms.clamp(250, 10_000);
        self.history_retention_days = self.history_retention_days.clamp(1, 365);

        let valid_levels = ["error", "warn", "info", "debug", "trace"];
        if !valid_levels.contains(&self.log_level.as_str()) {
            self.log_level = "info".to_string();
        }

        // Dynamic scheduler safety bounds
        self.dynamic_scheduler.system_cpu_high_pct =
            self.dynamic_scheduler.system_cpu_high_pct.clamp(30.0, 99.0);
        self.dynamic_scheduler.system_cpu_restore_pct = self
            .dynamic_scheduler
            .system_cpu_restore_pct
            .clamp(10.0, self.dynamic_scheduler.system_cpu_high_pct - 5.0);
        self.dynamic_scheduler.process_cpu_high_pct =
            self.dynamic_scheduler.process_cpu_high_pct.clamp(5.0, 95.0);
        self.dynamic_scheduler.system_high_duration_secs =
            self.dynamic_scheduler.system_high_duration_secs.clamp(2, 300);
        self.dynamic_scheduler.process_high_duration_secs =
            self.dynamic_scheduler.process_high_duration_secs.clamp(2, 600);
        self.dynamic_scheduler.restore_duration_secs =
            self.dynamic_scheduler.restore_duration_secs.clamp(2, 300);
        self.dynamic_scheduler.cooldown_secs =
            self.dynamic_scheduler.cooldown_secs.clamp(5, 3600);

        // Auto memory clean safety bounds
        self.auto_memory_clean.min_working_set_mb =
            self.auto_memory_clean.min_working_set_mb.clamp(1, 4096);
        self.auto_memory_clean.memory_threshold_pct =
            self.auto_memory_clean.memory_threshold_pct.clamp(50.0, 98.0);
        self.auto_memory_clean.hysteresis_pct =
            self.auto_memory_clean.hysteresis_pct.clamp(2.0, 30.0);
        self.auto_memory_clean.duration_secs =
            self.auto_memory_clean.duration_secs.clamp(5, 600);
        self.auto_memory_clean.interval_secs =
            self.auto_memory_clean.interval_secs.clamp(30, 86_400);
        self.auto_memory_clean.cooldown_secs =
            self.auto_memory_clean.cooldown_secs.clamp(30, 86_400);

        // Online update settings sanitization
        let trimmed_repo = self.updates.github_repo.trim().to_string();
        if is_valid_github_repo(&trimmed_repo) {
            self.updates.github_repo = trimmed_repo;
        } else {
            self.updates.github_repo = DEFAULT_UPDATE_GITHUB_REPO.to_string();
        }
    }

    /// Loads configuration from disk. Returns defaults if the file does not exist yet.
    pub fn load_from_file(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        let mut cfg: Self = serde_json::from_str(&raw)
            .map_err(|e| OptimizerError::ConfigError(format!("Failed to parse {}: {e}", path.display())))?;
        cfg.normalize();
        Ok(cfg)
    }

    /// Atomically persists configuration to disk by writing to a sibling `.tmp` file and renaming.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        let mut normalized = self.clone();
        normalized.normalize();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = serde_json::to_string_pretty(&normalized)?;
        let tmp_path = path.with_extension("json.tmp");
        fs::write(&tmp_path, serialized)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_and_normalization() {
        let tmp = std::env::temp_dir().join(format!(
            "rso_cfg_test_{}.json",
            std::process::id()
        ));
        let cfg = AppConfig {
            process_refresh_interval_ms: 50, // too low -> should clamp to 250
            language: "invalid".into(),
            dynamic_scheduler: DynamicSchedulerSettings {
                system_cpu_high_pct: 80.0,
                system_cpu_restore_pct: 90.0, // higher than high -> clamps to 75.0
                ..Default::default()
            },
            ..Default::default()
        };

        cfg.save_to_file(&tmp).expect("save config");
        let loaded = AppConfig::load_from_file(&tmp).expect("load config");
        assert_eq!(loaded.process_refresh_interval_ms, 250);
        assert_eq!(loaded.dynamic_scheduler.system_cpu_restore_pct, 75.0);
        assert_eq!(loaded.language, "zh-CN");
        assert!(!loaded.auto_memory_clean.enabled);
        assert_eq!(
            loaded.auto_memory_clean.clean_scope,
            AutoMemoryCleanScope::AllUserProcesses
        );
        assert_eq!(loaded.auto_memory_clean.min_working_set_mb, 16);
        assert!(loaded.dynamic_scheduler.dry_run);
        assert!(!loaded.updates.auto_check_on_startup);
        assert_eq!(loaded.updates.github_repo, DEFAULT_UPDATE_GITHUB_REPO);
        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn update_repo_sanitization() {
        let mut cfg = AppConfig::default();
        cfg.updates.github_repo = "https://evil.example/foo/bar".to_string();
        cfg.normalize();
        assert_eq!(cfg.updates.github_repo, DEFAULT_UPDATE_GITHUB_REPO);

        cfg.updates.github_repo = "  leye123/optimUse  ".to_string();
        cfg.normalize();
        assert_eq!(cfg.updates.github_repo, "leye123/optimUse");
    }
}
