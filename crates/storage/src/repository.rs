//! Thread-safe SQLite repository for rules, settings, performance profiles, rollback state,
//! telemetry history, audit logs, retention cleanup, and data export.

use std::path::Path;

use optimizer_common::{AppConfig, OptimizerError, Result};
use optimizer_core::{
    MatchingMode, MemoryHistoryPoint, ModeRollbackSnapshot, OperationLogEntry, PerformanceProfile,
    PriorityClass, ProcessIdentity, ProcessRule, RuleCondition, RulePowerOverrideSnapshot,
    SavedProcessState, SystemHistoryPoint, WatchdogRule,
};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::batch_writer::ProcessHistoryRow;
use crate::migrations::run_migrations;

/// Complete JSON export bundle produced by `StorageRepository::export_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPayload {
    pub exported_at_ms: i64,
    pub settings: AppConfig,
    pub rules: Vec<ProcessRule>,
    pub performance_profiles: Vec<PerformanceProfile>,
    pub recent_logs: Vec<OperationLogEntry>,
    pub recent_system_history: Vec<SystemHistoryPoint>,
    pub recent_memory_history: Vec<MemoryHistoryPoint>,
}

/// Thread-safe SQLite persistence facade.
pub struct StorageRepository {
    conn: Mutex<Connection>,
}

impl StorageRepository {
    /// Opens (or creates) a SQLite database at `path` and applies all pending schema migrations.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)
            .map_err(|e| OptimizerError::StorageError(format!("Open SQLite failed: {e}")))?;
        run_migrations(&mut conn)?;
        let repo = Self {
            conn: Mutex::new(conn),
        };
        repo.ensure_default_profiles()?;
        Ok(repo)
    }

    /// Opens an in-memory SQLite database (primarily for tests).
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()
            .map_err(|e| OptimizerError::StorageError(format!("Open in-memory SQLite failed: {e}")))?;
        run_migrations(&mut conn)?;
        let repo = Self {
            conn: Mutex::new(conn),
        };
        repo.ensure_default_profiles()?;
        Ok(repo)
    }

    fn ensure_default_profiles(&self) -> Result<()> {
        let existing = self.list_performance_profiles()?;
        if existing.is_empty() {
            for profile in PerformanceProfile::default_builtins() {
                self.upsert_performance_profile(&profile)?;
            }
        }
        Ok(())
    }

    // ---------- App Settings ----------

    pub fn save_app_config(&self, config: &AppConfig) -> Result<()> {
        let json = serde_json::to_string(config)?;
        let now = chrono::Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO app_settings (key, value, updated_at) VALUES ('app_config', ?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![json, now],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Save app_config failed: {e}")))?;
        Ok(())
    }

    pub fn load_app_config(&self) -> Result<Option<AppConfig>> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = 'app_config'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| OptimizerError::StorageError(format!("Load app_config failed: {e}")))?;

        match raw {
            Some(s) => {
                let mut cfg: AppConfig = serde_json::from_str(&s)?;
                cfg.normalize();
                Ok(Some(cfg))
            }
            None => Ok(None),
        }
    }

    // ---------- Persistent Mode & Rule Power-Plan Rollback Snapshots ----------

    pub fn save_mode_rollback_state(&self, state: Option<&ModeRollbackSnapshot>) -> Result<()> {
        let conn = self.conn.lock();
        match state {
            Some(snap) => {
                let json = serde_json::to_string(snap)?;
                let now = chrono::Utc::now().timestamp_millis();
                conn.execute(
                    "INSERT INTO app_settings (key, value, updated_at) VALUES ('mode_rollback_state', ?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![json, now],
                )
                .map_err(|e| {
                    OptimizerError::StorageError(format!("Save mode_rollback_state failed: {e}"))
                })?;
            }
            None => {
                conn.execute(
                    "DELETE FROM app_settings WHERE key = 'mode_rollback_state'",
                    [],
                )
                .map_err(|e| {
                    OptimizerError::StorageError(format!("Clear mode_rollback_state failed: {e}"))
                })?;
            }
        }
        Ok(())
    }

    pub fn load_mode_rollback_state(&self) -> Result<Option<ModeRollbackSnapshot>> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = 'mode_rollback_state'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| {
                OptimizerError::StorageError(format!("Load mode_rollback_state failed: {e}"))
            })?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s).ok()),
            None => Ok(None),
        }
    }

    pub fn save_rule_power_override(
        &self,
        state: Option<&RulePowerOverrideSnapshot>,
    ) -> Result<()> {
        let conn = self.conn.lock();
        match state {
            Some(snap) => {
                let json = serde_json::to_string(snap)?;
                let now = chrono::Utc::now().timestamp_millis();
                conn.execute(
                    "INSERT INTO app_settings (key, value, updated_at) VALUES ('rule_power_override', ?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                    params![json, now],
                )
                .map_err(|e| {
                    OptimizerError::StorageError(format!("Save rule_power_override failed: {e}"))
                })?;
            }
            None => {
                conn.execute(
                    "DELETE FROM app_settings WHERE key = 'rule_power_override'",
                    [],
                )
                .map_err(|e| {
                    OptimizerError::StorageError(format!("Clear rule_power_override failed: {e}"))
                })?;
            }
        }
        Ok(())
    }

    pub fn load_rule_power_override(&self) -> Result<Option<RulePowerOverrideSnapshot>> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = 'rule_power_override'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| {
                OptimizerError::StorageError(format!("Load rule_power_override failed: {e}"))
            })?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s).ok()),
            None => Ok(None),
        }
    }

    // ---------- Process Rules ----------

    pub fn list_rules(&self) -> Result<Vec<ProcessRule>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT rule_id, rule_name, enabled, process_name, executable_path, parent_process_name,
                        matching_mode, priority, cpu_sets_json, efficiency_mode, memory_cleaning_enabled, power_plan_guid,
                        restore_on_exit, condition_json, cooldown_secs, created_at, updated_at
                 FROM process_rules ORDER BY created_at ASC",
            )
            .map_err(|e| OptimizerError::StorageError(format!("Prepare list_rules failed: {e}")))?;

        let rows = stmt
            .query_map([], |row| {
                let mode_str: String = row.get(6)?;
                let prio_str: Option<String> = row.get(7)?;
                let cpu_sets_json: Option<String> = row.get(8)?;
                let eco_raw: Option<i64> = row.get(9)?;
                let cond_json: String = row.get(13)?;

                let matching_mode: MatchingMode =
                    serde_json::from_str(&mode_str).unwrap_or(MatchingMode::ExactName);
                let priority: Option<PriorityClass> =
                    prio_str.and_then(|s| serde_json::from_str(&s).ok());
                let cpu_sets: Option<Vec<u32>> =
                    cpu_sets_json.and_then(|s| serde_json::from_str(&s).ok());
                let condition: RuleCondition =
                    serde_json::from_str(&cond_json).unwrap_or_default();

                Ok(ProcessRule {
                    rule_id: row.get(0)?,
                    rule_name: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    process_name: row.get(3)?,
                    executable_path: row.get(4)?,
                    parent_process_name: row.get(5)?,
                    matching_mode,
                    priority,
                    cpu_sets,
                    efficiency_mode: eco_raw.map(|v| v != 0),
                    memory_cleaning_enabled: row.get::<_, i64>(10)? != 0,
                    power_plan_guid: row.get(11)?,
                    restore_on_exit: row.get::<_, i64>(12)? != 0,
                    condition,
                    cooldown_secs: row.get::<_, i64>(14)?.max(0) as u64,
                    created_at: row.get(15)?,
                    updated_at: row.get(16)?,
                })
            })
            .map_err(|e| OptimizerError::StorageError(format!("Query list_rules failed: {e}")))?;

        let mut rules = Vec::new();
        for item in rows {
            rules.push(
                item.map_err(|e| OptimizerError::StorageError(format!("Read rule row failed: {e}")))?,
            );
        }
        Ok(rules)
    }

    pub fn upsert_rule(&self, rule: &ProcessRule) -> Result<()> {
        let mode_json = serde_json::to_string(&rule.matching_mode)?;
        let prio_json = match rule.priority {
            Some(p) => Some(serde_json::to_string(&p)?),
            None => None,
        };
        let cpu_sets_json = match &rule.cpu_sets {
            Some(c) => Some(serde_json::to_string(c)?),
            None => None,
        };
        let cond_json = serde_json::to_string(&rule.condition)?;

        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO process_rules (
                rule_id, rule_name, enabled, process_name, executable_path, parent_process_name,
                matching_mode, priority, cpu_sets_json, efficiency_mode, memory_cleaning_enabled, power_plan_guid,
                restore_on_exit, condition_json, cooldown_secs, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(rule_id) DO UPDATE SET
                rule_name = excluded.rule_name,
                enabled = excluded.enabled,
                process_name = excluded.process_name,
                executable_path = excluded.executable_path,
                parent_process_name = excluded.parent_process_name,
                matching_mode = excluded.matching_mode,
                priority = excluded.priority,
                cpu_sets_json = excluded.cpu_sets_json,
                efficiency_mode = excluded.efficiency_mode,
                memory_cleaning_enabled = excluded.memory_cleaning_enabled,
                power_plan_guid = excluded.power_plan_guid,
                restore_on_exit = excluded.restore_on_exit,
                condition_json = excluded.condition_json,
                cooldown_secs = excluded.cooldown_secs,
                updated_at = excluded.updated_at",
            params![
                rule.rule_id,
                rule.rule_name,
                i64::from(rule.enabled),
                rule.process_name,
                rule.executable_path,
                rule.parent_process_name,
                mode_json,
                prio_json,
                cpu_sets_json,
                rule.efficiency_mode.map(i64::from),
                i64::from(rule.memory_cleaning_enabled),
                rule.power_plan_guid,
                i64::from(rule.restore_on_exit),
                cond_json,
                rule.cooldown_secs as i64,
                rule.created_at,
                rule.updated_at,
            ],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Upsert rule failed: {e}")))?;
        Ok(())
    }

    pub fn delete_rule(&self, rule_id: &str) -> Result<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM process_rules WHERE rule_id = ?1", params![rule_id])
            .map_err(|e| OptimizerError::StorageError(format!("Delete rule failed: {e}")))?;
        Ok(affected > 0)
    }

    // ---------- Watchdog Rules ----------

    pub fn list_watchdog_rules(&self) -> Result<Vec<WatchdogRule>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT payload_json FROM watchdog_rules ORDER BY updated_at ASC")
            .map_err(|e| OptimizerError::StorageError(format!("Prepare watchdog rules failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| OptimizerError::StorageError(format!("Query watchdog rules failed: {e}")))?;

        let mut out = Vec::new();
        for raw in rows {
            let json = raw
                .map_err(|e| OptimizerError::StorageError(format!("Read watchdog rule failed: {e}")))?;
            if let Ok(rule) = serde_json::from_str::<WatchdogRule>(&json) {
                out.push(rule);
            }
        }
        Ok(out)
    }

    pub fn upsert_watchdog_rule(&self, rule: &WatchdogRule) -> Result<()> {
        let json = serde_json::to_string(rule)?;
        let now = chrono::Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO watchdog_rules (id, payload_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET payload_json = excluded.payload_json, updated_at = excluded.updated_at",
            params![rule.id, json, now],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Upsert watchdog rule failed: {e}")))?;
        Ok(())
    }

    pub fn delete_watchdog_rule(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM watchdog_rules WHERE id = ?1", params![id])
            .map_err(|e| OptimizerError::StorageError(format!("Delete watchdog rule failed: {e}")))?;
        Ok(affected > 0)
    }

    // ---------- Performance Profiles ----------

    pub fn list_performance_profiles(&self) -> Result<Vec<PerformanceProfile>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT payload_json FROM performance_profiles ORDER BY id ASC")
            .map_err(|e| OptimizerError::StorageError(format!("Prepare profiles failed: {e}")))?;

        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| OptimizerError::StorageError(format!("Query profiles failed: {e}")))?;

        let mut out = Vec::new();
        for raw in rows {
            let json =
                raw.map_err(|e| OptimizerError::StorageError(format!("Read profile failed: {e}")))?;
            if let Ok(profile) = serde_json::from_str::<PerformanceProfile>(&json) {
                out.push(profile);
            }
        }
        Ok(out)
    }

    pub fn upsert_performance_profile(&self, profile: &PerformanceProfile) -> Result<()> {
        let json = serde_json::to_string(profile)?;
        let now = chrono::Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO performance_profiles (id, payload_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET payload_json = excluded.payload_json, updated_at = excluded.updated_at",
            params![profile.id, json, now],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Upsert profile failed: {e}")))?;
        Ok(())
    }

    pub fn delete_performance_profile(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock();
        let affected = conn
            .execute("DELETE FROM performance_profiles WHERE id = ?1", params![id])
            .map_err(|e| OptimizerError::StorageError(format!("Delete profile failed: {e}")))?;
        Ok(affected > 0)
    }

    // ---------- Saved Rollback Process States ----------

    pub fn save_process_state(&self, state: &SavedProcessState) -> Result<()> {
        let json = serde_json::to_string(state)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO saved_process_states (pid, creation_time_100ns, payload_json, saved_at_ms)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(pid, creation_time_100ns) DO UPDATE SET
               payload_json = excluded.payload_json,
               saved_at_ms = excluded.saved_at_ms",
            params![
                state.identity.pid as i64,
                state.identity.creation_time_100ns as i64,
                json,
                state.saved_at_ms
            ],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Save process state failed: {e}")))?;
        Ok(())
    }

    pub fn delete_process_state(&self, identity: ProcessIdentity) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM saved_process_states WHERE pid = ?1 AND creation_time_100ns = ?2",
            params![identity.pid as i64, identity.creation_time_100ns as i64],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Delete process state failed: {e}")))?;
        Ok(())
    }

    pub fn load_saved_process_states(&self) -> Result<Vec<SavedProcessState>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT payload_json FROM saved_process_states")
            .map_err(|e| OptimizerError::StorageError(format!("Prepare saved states failed: {e}")))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| OptimizerError::StorageError(format!("Query saved states failed: {e}")))?;

        let mut out = Vec::new();
        for raw in rows {
            if let Ok(json) = raw
                && let Ok(state) = serde_json::from_str::<SavedProcessState>(&json) {
                    out.push(state);
                }
        }
        Ok(out)
    }

    // ---------- Batched Telemetry & Operation Logs ----------

    /// Inserts queued system, memory, process telemetry and operation logs in one atomic transaction.
    pub fn insert_telemetry_batch(
        &self,
        system_points: &[SystemHistoryPoint],
        memory_points: &[MemoryHistoryPoint],
        process_rows: &[ProcessHistoryRow],
        logs: &[OperationLogEntry],
    ) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin batch tx failed: {e}")))?;

        if !system_points.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO system_history (timestamp_ms, cpu_usage_pct, memory_usage_pct, disk_usage_pct, process_count)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )
                .map_err(|e| OptimizerError::StorageError(format!("Prepare system_history failed: {e}")))?;
            for p in system_points {
                stmt.execute(params![
                    p.timestamp_ms,
                    p.cpu_usage_pct as f64,
                    p.memory_usage_pct as f64,
                    p.disk_usage_pct as f64,
                    p.process_count as i64
                ])
                .map_err(|e| OptimizerError::StorageError(format!("Insert system_history failed: {e}")))?;
            }
        }

        if !memory_points.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO memory_history (timestamp_ms, total_physical_bytes, used_physical_bytes,
                                                 available_physical_bytes, memory_load_pct, commit_total_bytes, system_cache_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(|e| OptimizerError::StorageError(format!("Prepare memory_history failed: {e}")))?;
            for m in memory_points {
                stmt.execute(params![
                    m.timestamp_ms,
                    m.total_physical_bytes as i64,
                    m.used_physical_bytes as i64,
                    m.available_physical_bytes as i64,
                    m.memory_load_pct as f64,
                    m.commit_total_bytes as i64,
                    m.system_cache_bytes as i64
                ])
                .map_err(|e| OptimizerError::StorageError(format!("Insert memory_history failed: {e}")))?;
            }
        }

        if !process_rows.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO process_history (timestamp_ms, pid, process_name, cpu_normalized_pct, working_set_bytes, private_bytes)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|e| OptimizerError::StorageError(format!("Prepare process_history failed: {e}")))?;
            for r in process_rows {
                stmt.execute(params![
                    r.timestamp_ms,
                    r.pid as i64,
                    r.process_name,
                    r.cpu_normalized_pct as f64,
                    r.working_set_bytes as i64,
                    r.private_bytes as i64
                ])
                .map_err(|e| OptimizerError::StorageError(format!("Insert process_history failed: {e}")))?;
            }
        }

        if !logs.is_empty() {
            let mut stmt = tx
                .prepare_cached(
                    "INSERT INTO operation_logs (timestamp_ms, category, action, target_pid, target_process,
                                                 before_value, after_value, success, dry_run, error_message, actor, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )
                .map_err(|e| OptimizerError::StorageError(format!("Prepare operation_logs failed: {e}")))?;
            for l in logs {
                let status_str = l.status.and_then(|s| serde_json::to_string(&s).ok());
                stmt.execute(params![
                    l.timestamp_ms,
                    l.category,
                    l.action,
                    l.target_pid.map(|p| p as i64),
                    l.target_process,
                    l.before_value,
                    l.after_value,
                    i64::from(l.success),
                    i64::from(l.dry_run),
                    l.error_message,
                    l.actor,
                    status_str
                ])
                .map_err(|e| OptimizerError::StorageError(format!("Insert operation_logs failed: {e}")))?;
            }
        }

        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit batch tx failed: {e}")))?;
        Ok(())
    }

    /// Immediately persists a single high-priority audit log (for manual user operations).
    pub fn insert_operation_log(&self, log: &OperationLogEntry) -> Result<()> {
        self.insert_telemetry_batch(&[], &[], &[], std::slice::from_ref(log))
    }

    /// Manually deletes rows from `operation_logs` (either all rows when `category` is `None`,
    /// or matching one/more comma-separated categories such as `"ipc"`).
    pub fn clear_operation_logs(&self, category: Option<&str>) -> Result<usize> {
        let conn = self.conn.lock();
        let cats: Vec<String> = category
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "all")
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let deleted = if cats.is_empty() {
            conn.execute("DELETE FROM operation_logs", [])
                .map_err(|e| {
                    OptimizerError::StorageError(format!("Clear all operation_logs failed: {e}"))
                })?
        } else {
            let placeholders = (1..=cats.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!("DELETE FROM operation_logs WHERE category IN ({placeholders})");
            let params_vec: Vec<&dyn rusqlite::ToSql> =
                cats.iter().map(|c| c as &dyn rusqlite::ToSql).collect();
            conn.execute(&sql, params_vec.as_slice()).map_err(|e| {
                OptimizerError::StorageError(format!("Clear filtered operation_logs failed: {e}"))
            })?
        };

        Ok(deleted)
    }

    pub fn query_operation_logs(
        &self,
        category: Option<&str>,
        since_ms: Option<i64>,
        search: Option<&str>,
        limit: usize,
    ) -> Result<Vec<OperationLogEntry>> {
        let conn = self.conn.lock();
        let cap = limit.clamp(1, 5000) as i64;

        let mut clauses: Vec<String> = Vec::new();
        let mut bound_values: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(cat) = category.map(str::trim).filter(|s| !s.is_empty() && *s != "all") {
            // Support comma-separated category groups such as "rule,scheduler".
            let parts: Vec<&str> = cat
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if parts.len() == 1 {
                clauses.push("category = ?".to_string());
                bound_values.push(rusqlite::types::Value::Text(parts[0].to_string()));
            } else if parts.len() > 1 {
                let placeholders = vec!["?"; parts.len()].join(", ");
                clauses.push(format!("category IN ({placeholders})"));
                for p in parts {
                    bound_values.push(rusqlite::types::Value::Text(p.to_string()));
                }
            }
        }

        if let Some(ts) = since_ms.filter(|&v| v > 0) {
            clauses.push("timestamp_ms >= ?".to_string());
            bound_values.push(rusqlite::types::Value::Integer(ts));
        }

        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let pattern = format!("%{}%", q.to_lowercase());
            clauses.push(
                "(LOWER(action) LIKE ? OR LOWER(COALESCE(target_process, '')) LIKE ? \
                 OR LOWER(COALESCE(after_value, '')) LIKE ? OR LOWER(COALESCE(error_message, '')) LIKE ? \
                 OR CAST(COALESCE(target_pid, -1) AS TEXT) LIKE ?)"
                    .to_string(),
            );
            for _ in 0..5 {
                bound_values.push(rusqlite::types::Value::Text(pattern.clone()));
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        bound_values.push(rusqlite::types::Value::Integer(cap));

        let sql = format!(
            "SELECT id, timestamp_ms, category, action, target_pid, target_process,
                    before_value, after_value, success, dry_run, error_message, actor, status
             FROM operation_logs {where_sql} ORDER BY timestamp_ms DESC LIMIT ?"
        );

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| OptimizerError::StorageError(format!("Prepare logs failed: {e}")))?;

        let rows = stmt
            .query_map(rusqlite::params_from_iter(bound_values.iter()), |row| {
                let success = row.get::<_, i64>(8)? != 0;
                let raw_status: Option<String> = row.get(12)?;
                let status = raw_status
                    .and_then(|s| serde_json::from_str::<optimizer_core::OperationStatus>(&s).ok())
                    .or(Some(if success {
                        optimizer_core::OperationStatus::Success
                    } else {
                        optimizer_core::OperationStatus::Failed
                    }));
                Ok(OperationLogEntry {
                    id: row.get(0)?,
                    timestamp_ms: row.get(1)?,
                    category: row.get(2)?,
                    action: row.get(3)?,
                    target_pid: row.get::<_, Option<i64>>(4)?.map(|v| v as u32),
                    target_process: row.get(5)?,
                    before_value: row.get(6)?,
                    after_value: row.get(7)?,
                    success,
                    status,
                    dry_run: row.get::<_, i64>(9)? != 0,
                    error_message: row.get(10)?,
                    actor: row.get(11)?,
                })
            })
            .map_err(|e| OptimizerError::StorageError(format!("Query logs failed: {e}")))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| OptimizerError::StorageError(format!("Read log row: {e}")))?);
        }
        Ok(out)
    }

    /// Exports filtered operation logs as UTF-8 BOM RFC-4180 CSV (Excel-friendly on Windows).
    pub fn export_logs_csv(
        &self,
        category: Option<&str>,
        since_ms: Option<i64>,
        search: Option<&str>,
        limit: usize,
    ) -> Result<String> {
        let rows = self.query_operation_logs(category, since_ms, search, limit)?;
        Ok(format_logs_csv(&rows))
    }

    pub fn query_system_history(&self, since_ms: i64, limit: usize) -> Result<Vec<SystemHistoryPoint>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT timestamp_ms, cpu_usage_pct, memory_usage_pct, disk_usage_pct, process_count
                 FROM system_history WHERE timestamp_ms >= ?1 ORDER BY timestamp_ms DESC LIMIT ?2",
            )
            .map_err(|e| OptimizerError::StorageError(format!("Prepare system_history: {e}")))?;

        let rows = stmt
            .query_map(params![since_ms, limit.clamp(1, 5000) as i64], |row| {
                Ok(SystemHistoryPoint {
                    timestamp_ms: row.get(0)?,
                    cpu_usage_pct: row.get::<_, f64>(1)? as f32,
                    memory_usage_pct: row.get::<_, f64>(2)? as f32,
                    disk_usage_pct: row.get::<_, f64>(3)? as f32,
                    process_count: row.get::<_, i64>(4)?.max(0) as u32,
                })
            })
            .map_err(|e| OptimizerError::StorageError(format!("Query system_history: {e}")))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| OptimizerError::StorageError(format!("Read sys hist: {e}")))?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn query_memory_history(&self, since_ms: i64, limit: usize) -> Result<Vec<MemoryHistoryPoint>> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT timestamp_ms, total_physical_bytes, used_physical_bytes, available_physical_bytes,
                        memory_load_pct, commit_total_bytes, system_cache_bytes
                 FROM memory_history WHERE timestamp_ms >= ?1 ORDER BY timestamp_ms DESC LIMIT ?2",
            )
            .map_err(|e| OptimizerError::StorageError(format!("Prepare memory_history: {e}")))?;

        let rows = stmt
            .query_map(params![since_ms, limit.clamp(1, 5000) as i64], |row| {
                Ok(MemoryHistoryPoint {
                    timestamp_ms: row.get(0)?,
                    total_physical_bytes: row.get::<_, i64>(1)?.max(0) as u64,
                    used_physical_bytes: row.get::<_, i64>(2)?.max(0) as u64,
                    available_physical_bytes: row.get::<_, i64>(3)?.max(0) as u64,
                    memory_load_pct: row.get::<_, f64>(4)? as f32,
                    commit_total_bytes: row.get::<_, i64>(5)?.max(0) as u64,
                    system_cache_bytes: row.get::<_, i64>(6)?.max(0) as u64,
                })
            })
            .map_err(|e| OptimizerError::StorageError(format!("Query memory_history: {e}")))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| OptimizerError::StorageError(format!("Read mem hist: {e}")))?);
        }
        out.reverse();
        Ok(out)
    }

    /// Deletes historical telemetry and audit records older than `retention_days`.
    pub fn purge_old_data(&self, retention_days: u32) -> Result<usize> {
        let cutoff_ms = chrono::Utc::now().timestamp_millis()
            - (retention_days.max(1) as i64) * 86_400 * 1000;
        let mut conn = self.conn.lock();
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin purge tx failed: {e}")))?;

        let mut deleted = 0usize;
        for table in [
            "system_history",
            "memory_history",
            "process_history",
            "operation_logs",
        ] {
            let sql = format!("DELETE FROM {table} WHERE timestamp_ms < ?1");
            deleted += tx
                .execute(&sql, params![cutoff_ms])
                .map_err(|e| OptimizerError::StorageError(format!("Purge {table} failed: {e}")))?;
        }
        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit purge tx failed: {e}")))?;
        Ok(deleted)
    }

    /// Exports rules, profiles, settings, logs, and recent history as structured JSON.
    pub fn export_json(&self, fallback_config: &AppConfig) -> Result<String> {
        let settings = self
            .load_app_config()?
            .unwrap_or_else(|| fallback_config.clone());
        let payload = ExportPayload {
            exported_at_ms: chrono::Utc::now().timestamp_millis(),
            settings,
            rules: self.list_rules()?,
            performance_profiles: self.list_performance_profiles()?,
            recent_logs: self.query_operation_logs(None, None, None, 500)?,
            recent_system_history: self.query_system_history(0, 500)?,
            recent_memory_history: self.query_memory_history(0, 500)?,
        };
        Ok(serde_json::to_string_pretty(&payload)?)
    }
}

/// Formats a slice of [`OperationLogEntry`] rows as UTF-8 BOM RFC-4180 CSV.
pub fn format_logs_csv(rows: &[OperationLogEntry]) -> String {
    let mut csv = String::with_capacity(rows.len() * 120 + 128);
    csv.push('\u{FEFF}');
    csv.push_str(
        "id,timestamp_utc,category,action,target_pid,target_process,before_value,after_value,success,dry_run,error_message,actor\r\n",
    );

    for row in rows {
        let ts_str = chrono::DateTime::from_timestamp_millis(row.timestamp_ms)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| row.timestamp_ms.to_string());
        let fields = [
            row.id.to_string(),
            ts_str,
            row.category.clone(),
            row.action.clone(),
            row.target_pid.map(|p| p.to_string()).unwrap_or_default(),
            row.target_process.clone().unwrap_or_default(),
            row.before_value.clone().unwrap_or_default(),
            row.after_value.clone().unwrap_or_default(),
            row.success.to_string(),
            row.dry_run.to_string(),
            row.error_message.clone().unwrap_or_default(),
            row.actor.clone(),
        ];
        for (idx, field) in fields.iter().enumerate() {
            if idx > 0 {
                csv.push(',');
            }
            csv.push_str(&escape_csv_field(field));
        }
        csv.push_str("\r\n");
    }
    csv
}

fn escape_csv_field(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch_writer::HistoryBatchBuffer;

    #[test]
    fn crud_rules_batch_telemetry_retention_and_export() {
        let repo = StorageRepository::open_in_memory().expect("open in-memory db");

        // Default performance profiles seeded automatically
        let profiles = repo.list_performance_profiles().expect("list profiles");
        assert!(profiles.len() >= 4);

        // Rule CRUD
        let mut rule = ProcessRule::new("Throttle encoder", "ffmpeg.exe");
        rule.priority = Some(PriorityClass::BelowNormal);
        rule.cpu_sets = Some(vec![256, 257]);
        repo.upsert_rule(&rule).expect("upsert rule");
        let rules = repo.list_rules().expect("list rules");
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].rule_name, "Throttle encoder");
        assert_eq!(rules[0].cpu_sets, Some(vec![256, 257]));

        // Batch writer
        let now = chrono::Utc::now().timestamp_millis();
        let old_ts = now - 30 * 86_400 * 1000;
        let batch = HistoryBatchBuffer::new(10);
        batch.push_system(SystemHistoryPoint {
            timestamp_ms: old_ts,
            cpu_usage_pct: 50.0,
            memory_usage_pct: 60.0,
            disk_usage_pct: 40.0,
            process_count: 120,
        });
        batch.push_system(SystemHistoryPoint {
            timestamp_ms: now,
            cpu_usage_pct: 25.0,
            memory_usage_pct: 55.0,
            disk_usage_pct: 40.0,
            process_count: 125,
        });
        batch.push_log(OperationLogEntry::new("process", "set_priority", "user"));
        let written = batch.flush(&repo).expect("flush batch");
        assert_eq!(written, 3);

        // Purge older than 14 days
        let purged = repo.purge_old_data(14).expect("purge");
        assert_eq!(purged, 1);

        let sys_hist = repo.query_system_history(0, 100).expect("query sys hist");
        assert_eq!(sys_hist.len(), 1);

        // Export JSON & CSV
        let exported = repo.export_json(&AppConfig::default()).expect("export");
        assert!(exported.contains("Throttle encoder"));

        let csv = repo
            .export_logs_csv(Some("process"), Some(now - 60_000), Some("set_priority"), 100)
            .expect("export csv");
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains("set_priority"));

        assert!(repo.delete_rule(&rule.rule_id).expect("delete rule"));
        assert!(repo.list_rules().expect("list after delete").is_empty());

        // Manual clear operation_logs (filtered by category and full clear)
        repo.insert_operation_log(&OperationLogEntry::new("ipc", "authorization_denied", "ipc:u"))
            .expect("insert ipc log");
        let cleared_ipc = repo.clear_operation_logs(Some("ipc")).expect("clear ipc");
        assert_eq!(cleared_ipc, 1);
        assert!(repo
            .query_operation_logs(Some("ipc"), None, None, 20)
            .expect("query ipc")
            .is_empty());
        let cleared_all = repo.clear_operation_logs(None).expect("clear all");
        assert!(cleared_all >= 1);
        assert!(repo
            .query_operation_logs(None, None, None, 20)
            .expect("query all")
            .is_empty());
    }
}
