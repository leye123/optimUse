//! Versioned SQLite schema migrations.

use optimizer_common::{OptimizerError, Result};
use rusqlite::Connection;

/// Current SQLite database schema version.
pub const LATEST_SCHEMA_VERSION: i64 = 4;

/// Applies all pending SQLite schema migrations inside transactions.
pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA busy_timeout = 5000;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );
        ",
    )
    .map_err(|e| OptimizerError::StorageError(format!("SQLite init pragma failed: {e}")))?;

    let current_version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )
        .map_err(|e| OptimizerError::StorageError(format!("Failed querying schema version: {e}")))?;

    if current_version < 1 {
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin migration v1 failed: {e}")))?;

        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS process_rules (
                rule_id TEXT PRIMARY KEY,
                rule_name TEXT NOT NULL,
                enabled INTEGER NOT NULL,
                process_name TEXT NOT NULL,
                executable_path TEXT,
                parent_process_name TEXT,
                matching_mode TEXT NOT NULL,
                priority TEXT,
                cpu_sets_json TEXT,
                memory_cleaning_enabled INTEGER NOT NULL DEFAULT 0,
                power_plan_guid TEXT,
                restore_on_exit INTEGER NOT NULL DEFAULT 0,
                condition_json TEXT NOT NULL,
                cooldown_secs INTEGER NOT NULL DEFAULT 10,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS process_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                pid INTEGER NOT NULL,
                process_name TEXT NOT NULL,
                cpu_normalized_pct REAL NOT NULL,
                working_set_bytes INTEGER NOT NULL,
                private_bytes INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_process_history_ts ON process_history(timestamp_ms);
            CREATE INDEX IF NOT EXISTS idx_process_history_name_ts ON process_history(process_name, timestamp_ms);

            CREATE TABLE IF NOT EXISTS memory_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                total_physical_bytes INTEGER NOT NULL,
                used_physical_bytes INTEGER NOT NULL,
                available_physical_bytes INTEGER NOT NULL,
                memory_load_pct REAL NOT NULL,
                commit_total_bytes INTEGER NOT NULL,
                system_cache_bytes INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_memory_history_ts ON memory_history(timestamp_ms);

            CREATE TABLE IF NOT EXISTS system_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                cpu_usage_pct REAL NOT NULL,
                memory_usage_pct REAL NOT NULL,
                disk_usage_pct REAL NOT NULL,
                process_count INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_system_history_ts ON system_history(timestamp_ms);

            CREATE TABLE IF NOT EXISTS operation_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                category TEXT NOT NULL,
                action TEXT NOT NULL,
                target_pid INTEGER,
                target_process TEXT,
                before_value TEXT,
                after_value TEXT,
                success INTEGER NOT NULL,
                dry_run INTEGER NOT NULL DEFAULT 0,
                error_message TEXT,
                actor TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_operation_logs_ts ON operation_logs(timestamp_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_operation_logs_cat ON operation_logs(category);

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS performance_profiles (
                id TEXT PRIMARY KEY,
                payload_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS saved_process_states (
                pid INTEGER NOT NULL,
                creation_time_100ns INTEGER NOT NULL,
                payload_json TEXT NOT NULL,
                saved_at_ms INTEGER NOT NULL,
                PRIMARY KEY (pid, creation_time_100ns)
            );
            ",
        )
        .map_err(|e| OptimizerError::StorageError(format!("Migration v1 DDL failed: {e}")))?;

        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![1i64, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Record migration v1 failed: {e}")))?;

        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit migration v1 failed: {e}")))?;
    }

    if current_version < 2 {
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin migration v2 failed: {e}")))?;

        tx.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS watchdog_rules (
                id TEXT PRIMARY KEY,
                payload_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            ",
        )
        .map_err(|e| OptimizerError::StorageError(format!("Migration v2 DDL failed: {e}")))?;

        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![2i64, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Record migration v2 failed: {e}")))?;

        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit migration v2 failed: {e}")))?;
    }

    if current_version < 3 {
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin migration v3 failed: {e}")))?;

        tx.execute_batch("ALTER TABLE operation_logs ADD COLUMN status TEXT;")
            .map_err(|e| OptimizerError::StorageError(format!("Migration v3 DDL failed: {e}")))?;

        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![3i64, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Record migration v3 failed: {e}")))?;

        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit migration v3 failed: {e}")))?;
    }

    if current_version < 4 {
        let tx = conn
            .transaction()
            .map_err(|e| OptimizerError::StorageError(format!("Begin migration v4 failed: {e}")))?;

        tx.execute_batch("ALTER TABLE process_rules ADD COLUMN efficiency_mode INTEGER;")
            .map_err(|e| OptimizerError::StorageError(format!("Migration v4 DDL failed: {e}")))?;

        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            rusqlite::params![4i64, chrono::Utc::now().timestamp_millis()],
        )
        .map_err(|e| OptimizerError::StorageError(format!("Record migration v4 failed: {e}")))?;

        tx.commit()
            .map_err(|e| OptimizerError::StorageError(format!("Commit migration v4 failed: {e}")))?;
    }

    Ok(())
}
