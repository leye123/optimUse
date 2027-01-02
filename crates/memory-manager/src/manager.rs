//! `MemoryManager` orchestrating real-time system memory stats, manual working set trimming
//! with before/after measurements, automatic policy evaluation, and bounded history buffers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use optimizer_common::{
    validate_process_action, AutoMemoryCleanSettings, MonotonicClock, ProcessActionKind, Result,
};
use optimizer_core::{
    AdvancedMemoryCapabilities, BulkWorkingSetCleanResult, CleanEffectivenessVerdict,
    MemoryCleanEffectiveness, MemoryHistoryPoint, MemoryPlatform, OperationLogEntry,
    ProcessIdentity, ProcessInfo, SystemMemoryInfo, WorkingSetCleanResult,
    WORKING_SET_CLEAN_NOTICE,
};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::auto_cleaner::AutoMemoryCleaner;

const MAX_MEMORY_HISTORY: usize = 300;
const MAX_CLEAN_HISTORY: usize = 200;
const MAX_EFFECTIVENESS_RECORDS: usize = 100;
/// Monotonic delay (15 seconds) after `EmptyWorkingSet` before measuring working set rebound.
const EFFECTIVENESS_FOLLOWUP_DELAY_MS: u64 = 15_000;

struct TrackedClean {
    identity: ProcessIdentity,
    cleaned_mono_ms: u64,
    record: MemoryCleanEffectiveness,
}

struct MemoryState {
    history: VecDeque<MemoryHistoryPoint>,
    clean_history: VecDeque<WorkingSetCleanResult>,
    effectiveness: VecDeque<TrackedClean>,
    standby_inspection_seen: bool,
    auto_cleaner: AutoMemoryCleaner,
}

/// Manages memory monitoring, manual working set cleanup, rebound tracking, and hysteresis auto-cleaning.
pub struct MemoryManager<M: MemoryPlatform> {
    platform: Arc<M>,
    self_pid: u32,
    clock: MonotonicClock,
    state: Mutex<MemoryState>,
}

impl<M: MemoryPlatform> MemoryManager<M> {
    pub fn new(platform: Arc<M>) -> Self {
        Self {
            platform,
            self_pid: std::process::id(),
            clock: MonotonicClock::new(),
            state: Mutex::new(MemoryState {
                history: VecDeque::with_capacity(MAX_MEMORY_HISTORY),
                clean_history: VecDeque::with_capacity(MAX_CLEAN_HISTORY),
                effectiveness: VecDeque::with_capacity(MAX_EFFECTIVENESS_RECORDS),
                standby_inspection_seen: false,
                auto_cleaner: AutoMemoryCleaner::new(),
            }),
        }
    }

    /// Queries system memory via public Win32 APIs and appends a point to rolling memory history.
    pub fn query_system_memory(&self) -> Result<SystemMemoryInfo> {
        let info = self.platform.query_system_memory()?;
        let mut guard = self.state.lock();
        if info.standby_bytes.is_some() {
            guard.standby_inspection_seen = true;
        }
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

    /// Returns post-clean effectiveness & 15s working-set rebound evaluations (newest first).
    pub fn effectiveness_history(&self) -> Vec<MemoryCleanEffectiveness> {
        self.state
            .lock()
            .effectiveness
            .iter()
            .rev()
            .map(|t| t.record.clone())
            .collect()
    }

    /// Evaluates pending working set clean records once 15 seconds (monotonic) have elapsed,
    /// reusing the already-sampled live `processes` list (zero extra Win32 syscalls).
    pub fn update_effectiveness(&self, mono_ms: u64, processes: &[ProcessInfo]) {
        let mut guard = self.state.lock();
        let has_due = guard.effectiveness.iter().any(|e| {
            e.record.verdict == CleanEffectivenessVerdict::Pending
                && mono_ms.saturating_sub(e.cleaned_mono_ms) >= EFFECTIVENESS_FOLLOWUP_DELAY_MS
        });
        if !has_due {
            return;
        }

        let live_by_id: HashMap<ProcessIdentity, u64> = processes
            .iter()
            .map(|p| (p.identity, p.working_set_bytes))
            .collect();
        let now_wall_ms = chrono::Utc::now().timestamp_millis();

        for entry in &mut guard.effectiveness {
            if entry.record.verdict != CleanEffectivenessVerdict::Pending {
                continue;
            }
            if mono_ms.saturating_sub(entry.cleaned_mono_ms) < EFFECTIVENESS_FOLLOWUP_DELAY_MS {
                continue;
            }

            entry.record.evaluated_at_ms = Some(now_wall_ms);
            match live_by_id.get(&entry.identity).copied() {
                None => {
                    entry.record.verdict = CleanEffectivenessVerdict::ProcessExited;
                }
                Some(followup_ws) => {
                    let after_ws = entry.record.after_ws_bytes;
                    let before_ws = entry.record.before_ws_bytes;
                    let immediate = entry.record.immediate_reclaimed_bytes;
                    let rebound_bytes = (followup_ws as i64) - (after_ws as i64);
                    let net_retained = (before_ws as i64) - (followup_ws as i64);
                    let rebound_pct = if immediate > 0 {
                        ((rebound_bytes.max(0) as f64 / immediate as f64) * 100.0)
                            .clamp(0.0, 200.0) as f32
                    } else {
                        0.0
                    };
                    let verdict = if rebound_pct < 35.0 {
                        CleanEffectivenessVerdict::Effective
                    } else if rebound_pct < 75.0 {
                        CleanEffectivenessVerdict::PartialRebound
                    } else {
                        CleanEffectivenessVerdict::HighRebound
                    };

                    entry.record.followup_ws_bytes = Some(followup_ws);
                    entry.record.rebound_bytes = Some(rebound_bytes);
                    entry.record.rebound_pct = Some(rebound_pct);
                    entry.record.net_retained_bytes = Some(net_retained);
                    entry.record.verdict = verdict;
                }
            }
        }
    }

    /// Returns advanced memory inspection capabilities (public PDH Standby List read-only inspection
    /// enabled when available; undocumented native purging APIs remain strictly disabled).
    pub fn advanced_capabilities(&self) -> AdvancedMemoryCapabilities {
        let mut standby_avail = self.state.lock().standby_inspection_seen;
        if !standby_avail
            && let Ok(mem) = self.platform.query_system_memory()
            && mem.standby_bytes.is_some()
        {
            standby_avail = true;
            self.state.lock().standby_inspection_seen = true;
        }
        AdvancedMemoryCapabilities {
            standby_list_inspection_available: standby_avail,
            system_cache_management_available: false,
            memory_pressure_analysis_available: true,
            experimental_native_api_enabled: false,
            notes: if standby_avail {
                "Uses documented public Win32 APIs (GlobalMemoryStatusEx, GetPerformanceInfo, PDH Performance Counters for Standby/Modified page lists, GetProcessMemoryInfo, EmptyWorkingSet). Undocumented native memory list purging remains disabled.".to_string()
            } else {
                AdvancedMemoryCapabilities::default().notes
            },
        }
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
        if reclaimed > 0 {
            self.enqueue_effectiveness_tracking(identity, &result, self.clock.now_ms());
        }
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

    fn enqueue_effectiveness_tracking(
        &self,
        identity: ProcessIdentity,
        result: &WorkingSetCleanResult,
        mono_ms: u64,
    ) {
        let mut guard = self.state.lock();
        if guard.effectiveness.len() >= MAX_EFFECTIVENESS_RECORDS {
            guard.effectiveness.pop_front();
        }
        guard.effectiveness.push_back(TrackedClean {
            identity,
            cleaned_mono_ms: mono_ms,
            record: MemoryCleanEffectiveness {
                id: Uuid::new_v4().to_string(),
                pid: result.pid,
                process_name: result.process_name.clone(),
                automatic: result.automatic,
                cleaned_at_ms: result.timestamp_ms,
                before_ws_bytes: result.before_working_set_bytes,
                after_ws_bytes: result.after_working_set_bytes,
                immediate_reclaimed_bytes: result.reclaimed_working_set_bytes,
                followup_ws_bytes: None,
                rebound_bytes: None,
                rebound_pct: None,
                net_retained_bytes: None,
                evaluated_at_ms: None,
                verdict: CleanEffectivenessVerdict::Pending,
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{PriorityClass, ProcessMemorySnapshot, ProcessStatus};

    struct MockMemPlat;
    impl MemoryPlatform for MockMemPlat {
        fn query_system_memory(&self) -> Result<SystemMemoryInfo> {
            Ok(SystemMemoryInfo {
                total_physical_bytes: 16 * 1024 * 1024 * 1024,
                used_physical_bytes: 8 * 1024 * 1024 * 1024,
                available_physical_bytes: 8 * 1024 * 1024 * 1024,
                memory_load_pct: 50.0,
                commit_total_bytes: 8 * 1024 * 1024 * 1024,
                commit_limit_bytes: 20 * 1024 * 1024 * 1024,
                commit_peak_bytes: 9 * 1024 * 1024 * 1024,
                pagefile_total_bytes: 20 * 1024 * 1024 * 1024,
                pagefile_available_bytes: 12 * 1024 * 1024 * 1024,
                pagefile_used_bytes: 8 * 1024 * 1024 * 1024,
                system_cache_bytes: 1024 * 1024 * 1024,
                kernel_total_bytes: 512 * 1024 * 1024,
                kernel_paged_bytes: 384 * 1024 * 1024,
                kernel_nonpaged_bytes: 128 * 1024 * 1024,
                page_size_bytes: 4096,
                standby_bytes: Some(2 * 1024 * 1024 * 1024),
                standby_core_bytes: Some(512 * 1024 * 1024),
                standby_normal_bytes: Some(1024 * 1024 * 1024),
                standby_reserve_bytes: Some(512 * 1024 * 1024),
                modified_page_list_bytes: Some(128 * 1024 * 1024),
                free_and_zero_bytes: Some(512 * 1024 * 1024),
                timestamp_ms: 0,
            })
        }
        fn query_process_memory(&self, _id: ProcessIdentity) -> Result<ProcessMemorySnapshot> {
            unreachable!()
        }
        fn empty_working_set(&self, _id: ProcessIdentity) -> Result<()> {
            Ok(())
        }
    }

    fn mk_proc(id: ProcessIdentity, name: &str, ws_mb: u64) -> ProcessInfo {
        ProcessInfo {
            identity: id,
            pid: id.pid,
            parent_pid: 1,
            name: name.into(),
            exe_path: None,
            start_time_unix_ms: None,
            cpu_usage_normalized_pct: 0.0,
            cpu_usage_single_core_pct: 0.0,
            working_set_bytes: ws_mb * 1024 * 1024,
            peak_working_set_bytes: ws_mb * 1024 * 1024,
            private_bytes: ws_mb * 1024 * 1024,
            pagefile_usage_bytes: ws_mb * 1024 * 1024,
            thread_count: 4,
            handle_count: 50,
            priority: Some(PriorityClass::Normal),
            efficiency_mode: Some(false),
            cpu_sets: vec![],
            affinity_mask: None,
            username: None,
            user_sid: None,
            session_id: Some(1),
            is_elevated: Some(false),
            is_critical: false,
            is_protected: false,
            access_limited: false,
            status: ProcessStatus::Running,
            managed_by_rule: None,
            throttled_by_scheduler: false,
        }
    }

    #[test]
    fn evaluates_cleaning_effectiveness_after_15s_rebound_window() {
        let mgr = MemoryManager::new(Arc::new(MockMemPlat));
        let id_good = ProcessIdentity::new(100, 1000);
        let id_thrash = ProcessIdentity::new(200, 2000);
        let id_exit = ProcessIdentity::new(300, 3000);

        let mk_res = |pid: u32, name: &str| WorkingSetCleanResult {
            pid,
            process_name: name.into(),
            before_working_set_bytes: 200 * 1024 * 1024,
            after_working_set_bytes: 100 * 1024 * 1024,
            reclaimed_working_set_bytes: 100 * 1024 * 1024,
            before_private_bytes: 150 * 1024 * 1024,
            after_private_bytes: 150 * 1024 * 1024,
            success: true,
            error: None,
            automatic: false,
            timestamp_ms: 1_700_000_000_000,
            notice: WORKING_SET_CLEAN_NOTICE.into(),
        };

        mgr.enqueue_effectiveness_tracking(id_good, &mk_res(100, "idle.exe"), 1_000);
        mgr.enqueue_effectiveness_tracking(id_thrash, &mk_res(200, "busy.exe"), 1_000);
        mgr.enqueue_effectiveness_tracking(id_exit, &mk_res(300, "short.exe"), 1_000);

        // Before 15s elapsed: stays Pending
        let procs = vec![
            mk_proc(id_good, "idle.exe", 110),
            mk_proc(id_thrash, "busy.exe", 190),
        ];
        mgr.update_effectiveness(10_000, &procs);
        assert!(mgr
            .effectiveness_history()
            .iter()
            .all(|r| r.verdict == CleanEffectivenessVerdict::Pending));

        // After 15s elapsed: classifies Effective (10% rebound), HighRebound (90%), and ProcessExited
        mgr.update_effectiveness(16_500, &procs);
        let hist = mgr.effectiveness_history();
        assert_eq!(hist.len(), 3);
        let find = |pid: u32| hist.iter().find(|r| r.pid == pid).unwrap();
        assert_eq!(find(100).verdict, CleanEffectivenessVerdict::Effective);
        assert_eq!(find(200).verdict, CleanEffectivenessVerdict::HighRebound);
        assert_eq!(find(300).verdict, CleanEffectivenessVerdict::ProcessExited);

        // Capabilities report standby inspection available via PDH
        assert!(mgr.advanced_capabilities().standby_list_inspection_available);
    }
}
