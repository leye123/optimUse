//! `MemoryManager` orchestrating real-time system memory stats, manual working set trimming
//! with before/after measurements, automatic policy evaluation, and bounded history buffers.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use optimizer_common::{
    validate_process_action, AutoMemoryCleanSettings, ProcessActionKind, Result,
};
use optimizer_core::{
    AdvancedMemoryCapabilities, BulkWorkingSetCleanResult, MemoryHistoryPoint, MemoryPlatform,
    OperationLogEntry, ProcessIdentity, ProcessInfo, SystemMemoryInfo, WorkingSetCleanResult,
    WORKING_SET_CLEAN_NOTICE,
};
use parking_lot::Mutex;

use crate::auto_cleaner::AutoMemoryCleaner;

const MAX_MEMORY_HISTORY: usize = 300;
const MAX_CLEAN_HISTORY: usize = 200;

struct MemoryState {
    history: VecDeque<MemoryHistoryPoint>,
    clean_history: VecDeque<WorkingSetCleanResult>,
    auto_cleaner: AutoMemoryCleaner,
}

/// Manages memory monitoring, manual working set cleanup, and hysteresis auto-cleaning.
pub struct MemoryManager<M: MemoryPlatform> {
    platform: Arc<M>,
    self_pid: u32,
    state: Mutex<MemoryState>,
}

impl<M: MemoryPlatform> MemoryManager<M> {
    pub fn new(platform: Arc<M>) -> Self {
        Self {
            platform,
            self_pid: std::process::id(),
            state: Mutex::new(MemoryState {
                history: VecDeque::with_capacity(MAX_MEMORY_HISTORY),
                clean_history: VecDeque::with_capacity(MAX_CLEAN_HISTORY),
                auto_cleaner: AutoMemoryCleaner::new(),
            }),
        }
    }

    /// Queries system memory via public Win32 APIs and appends a point to rolling memory history.
    pub fn query_system_memory(&self) -> Result<SystemMemoryInfo> {
        let info = self.platform.query_system_memory()?;
        let mut guard = self.state.lock();
        if guard.history.len() >= MAX_MEMORY_HISTORY {
            guard.history.pop_front();
        }
        guard.history.push_back(MemoryHistoryPoint {
            timestamp_ms: info.timestamp_ms,
            total_physical_bytes: info.total_physical_bytes,
            used_physical_bytes: info.used_physical_bytes,
            available_physical_bytes: info.available_physical_bytes,
            memory_load_pct: info.memory_load_pct,
            commit_total_bytes: info.commit_total_bytes,
            system_cache_bytes: info.system_cache_bytes,
        });
        Ok(info)
    }

    /// Returns recent in-memory system memory trend samples.
    pub fn recent_history(&self) -> Vec<MemoryHistoryPoint> {
        self.state.lock().history.iter().cloned().collect()
    }

    /// Returns recent manual and automatic working set cleanup results.
    pub fn clean_history(&self) -> Vec<WorkingSetCleanResult> {
        self.state.lock().clean_history.iter().cloned().collect()
    }

    /// Returns reserved advanced memory feature flags (v1 safely disables undocumented native APIs).
    pub fn advanced_capabilities(&self) -> AdvancedMemoryCapabilities {
        AdvancedMemoryCapabilities::default()
    }

    /// Executes `EmptyWorkingSet` on a specific process, recording exact before/after working set
    /// and private bytes plus clear user-facing disclosure notes.
    pub fn clean_process_working_set(
        &self,
        identity: ProcessIdentity,
        process_name: &str,
        is_critical: bool,
        automatic: bool,
        actor: &str,
    ) -> (WorkingSetCleanResult, OperationLogEntry) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut log = OperationLogEntry::new("memory", "empty_working_set", actor);
        log.target_pid = Some(identity.pid);
        log.target_process = Some(process_name.to_string());

        // Enforce protection rules before opening or trimming any process.
        if let Err(err) = validate_process_action(
            identity.pid,
            process_name,
            is_critical,
            identity.pid == self.self_pid,
            ProcessActionKind::EmptyWorkingSet,
        ) {
            let result = WorkingSetCleanResult {
                pid: identity.pid,
                process_name: process_name.to_string(),
                before_working_set_bytes: 0,
                after_working_set_bytes: 0,
                reclaimed_working_set_bytes: 0,
                before_private_bytes: 0,
                after_private_bytes: 0,
                success: false,
                error: Some(err.to_string()),
                automatic,
                timestamp_ms: now_ms,
                notice: WORKING_SET_CLEAN_NOTICE.to_string(),
            };
            log.success = false;
            log.error_message = result.error.clone();
            self.record_clean_result(result.clone());
            return (result, log);
        }

        // 1. Read before memory counters.
        let before = match self.platform.query_process_memory(identity) {
            Ok(m) => m,
            Err(err) => {
                let result = WorkingSetCleanResult {
                    pid: identity.pid,
                    process_name: process_name.to_string(),
                    before_working_set_bytes: 0,
                    after_working_set_bytes: 0,
                    reclaimed_working_set_bytes: 0,
                    before_private_bytes: 0,
                    after_private_bytes: 0,
                    success: false,
                    error: Some(err.to_string()),
                    automatic,
                    timestamp_ms: now_ms,
                    notice: WORKING_SET_CLEAN_NOTICE.to_string(),
                };
                log.success = false;
                log.error_message = result.error.clone();
                self.record_clean_result(result.clone());
                return (result, log);
            }
        };

        log.before_value = Some(format!(
            "WS={} MiB, Private={} MiB",
            before.working_set_bytes / (1024 * 1024),
            before.private_bytes / (1024 * 1024)
        ));

        // 2. Execute EmptyWorkingSet.
        if let Err(err) = self.platform.empty_working_set(identity) {
            let result = WorkingSetCleanResult {
                pid: identity.pid,
                process_name: process_name.to_string(),
                before_working_set_bytes: before.working_set_bytes,
                after_working_set_bytes: before.working_set_bytes,
                reclaimed_working_set_bytes: 0,
                before_private_bytes: before.private_bytes,
                after_private_bytes: before.private_bytes,
                success: false,
                error: Some(err.to_string()),
                automatic,
                timestamp_ms: now_ms,
                notice: WORKING_SET_CLEAN_NOTICE.to_string(),
            };
            log.success = false;
            log.error_message = result.error.clone();
            self.record_clean_result(result.clone());
            return (result, log);
        }

        // 3. Re-read after memory counters.
        let after = self
            .platform
            .query_process_memory(identity)
            .unwrap_or_else(|_| before.clone());

        let reclaimed = (before.working_set_bytes as i64) - (after.working_set_bytes as i64);

        log.after_value = Some(format!(
            "WS={} MiB (delta {:+} MiB), Private={} MiB",
            after.working_set_bytes / (1024 * 1024),
            -(reclaimed / (1024 * 1024)),
            after.private_bytes / (1024 * 1024)
        ));
        log.success = true;

        let result = WorkingSetCleanResult {
            pid: identity.pid,
            process_name: process_name.to_string(),
            before_working_set_bytes: before.working_set_bytes,
            after_working_set_bytes: after.working_set_bytes,
            reclaimed_working_set_bytes: reclaimed,
            before_private_bytes: before.private_bytes,
            after_private_bytes: after.private_bytes,
            success: true,
            error: None,
            automatic,
            timestamp_ms: now_ms,
            notice: WORKING_SET_CLEAN_NOTICE.to_string(),
        };

        self.record_clean_result(result.clone());
        (result, log)
    }

    /// Trims working sets across all eligible non-protected, non-excluded user processes
    /// using strictly documented `EmptyWorkingSet`, returning aggregated before/after metrics.
    pub fn clean_all_user_working_sets(
        &self,
        processes: &[ProcessInfo],
        excluded_processes: &[String],
        min_working_set_bytes: u64,
        actor: &str,
    ) -> (BulkWorkingSetCleanResult, OperationLogEntry) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let sys_before = self.platform.query_system_memory().ok();

        let excluded: HashSet<String> = excluded_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let mut attempted = 0usize;
        let mut cleaned = 0usize;
        let mut skipped = 0usize;
        let mut failed = 0usize;
        let mut total_before_ws: u64 = 0;
        let mut total_after_ws: u64 = 0;
        let mut succeeded_items: Vec<WorkingSetCleanResult> = Vec::new();

        for proc_info in processes {
            if proc_info.is_protected
                || proc_info.is_critical
                || proc_info.pid == self.self_pid
                || proc_info.pid == 0
                || proc_info.pid == 4
            {
                skipped += 1;
                continue;
            }
            if excluded.contains(&proc_info.name.to_ascii_lowercase()) {
                skipped += 1;
                continue;
            }
            if proc_info.working_set_bytes < min_working_set_bytes {
                skipped += 1;
                continue;
            }

            attempted += 1;
            let (res, _per_proc_log) = self.clean_process_working_set(
                proc_info.identity,
                &proc_info.name,
                proc_info.is_critical,
                false,
                actor,
            );
            if res.success {
                cleaned += 1;
                total_before_ws = total_before_ws.saturating_add(res.before_working_set_bytes);
                total_after_ws = total_after_ws.saturating_add(res.after_working_set_bytes);
                succeeded_items.push(res);
            } else {
                failed += 1;
            }
        }

        let sys_after = self.platform.query_system_memory().ok();
        let total_reclaimed = (total_before_ws as i64) - (total_after_ws as i64);

        succeeded_items.sort_by(|a, b| {
            b.reclaimed_working_set_bytes
                .cmp(&a.reclaimed_working_set_bytes)
        });
        succeeded_items.truncate(10);

        let sys_before_used = sys_before.as_ref().map(|m| m.used_physical_bytes).unwrap_or(0);
        let sys_after_used = sys_after.as_ref().map(|m| m.used_physical_bytes).unwrap_or(sys_before_used);
        let sys_before_pct = sys_before.as_ref().map(|m| m.memory_load_pct).unwrap_or(0.0);
        let sys_after_pct = sys_after.as_ref().map(|m| m.memory_load_pct).unwrap_or(sys_before_pct);

        let bulk = BulkWorkingSetCleanResult {
            attempted_count: attempted,
            cleaned_count: cleaned,
            skipped_count: skipped,
            failed_count: failed,
            total_before_working_set_bytes: total_before_ws,
            total_after_working_set_bytes: total_after_ws,
            total_reclaimed_working_set_bytes: total_reclaimed,
            system_before_used_bytes: sys_before_used,
            system_after_used_bytes: sys_after_used,
            system_before_load_pct: sys_before_pct,
            system_after_load_pct: sys_after_pct,
            timestamp_ms: now_ms,
            notice: WORKING_SET_CLEAN_NOTICE.to_string(),
            top_reclaimed: succeeded_items,
        };

        let mut log = OperationLogEntry::new("memory", "bulk_empty_working_set", actor);
        log.before_value = Some(format!(
            "RAM {:.1}% / WS {} MiB",
            sys_before_pct,
            total_before_ws / (1024 * 1024)
        ));
        log.after_value = Some(format!(
            "Cleaned {}/{} (skipped {}, failed {}), WS -{} MiB, RAM {:.1}%",
            cleaned,
            attempted,
            skipped,
            failed,
            total_reclaimed.max(0) / (1024 * 1024),
            sys_after_pct
        ));
        log.success = cleaned > 0 || attempted == 0;

        (bulk, log)
    }

    /// Evaluates automatic memory cleaning rules on a periodic tick using monotonic `mono_ms`.
    pub fn tick_auto_clean(
        &self,
        mono_ms: u64,
        sys_mem: &SystemMemoryInfo,
        processes: &[ProcessInfo],
        settings: &AutoMemoryCleanSettings,
    ) -> Vec<(WorkingSetCleanResult, OperationLogEntry)> {
        let targets = {
            let mut guard = self.state.lock();
            guard
                .auto_cleaner
                .evaluate_targets(mono_ms, sys_mem, processes, settings, self.self_pid)
        };

        let mut outcomes = Vec::with_capacity(targets.len());
        for proc_info in targets {
            outcomes.push(self.clean_process_working_set(
                proc_info.identity,
                &proc_info.name,
                proc_info.is_critical,
                true,
                "auto_memory",
            ));
        }
        outcomes
    }

    fn record_clean_result(&self, result: WorkingSetCleanResult) {
        let mut guard = self.state.lock();
        if guard.clean_history.len() >= MAX_CLEAN_HISTORY {
            guard.clean_history.pop_front();
        }
        guard.clean_history.push_back(result);
    }
}
