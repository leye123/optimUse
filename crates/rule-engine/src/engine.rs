//! Automation rule execution engine:
//! - Matches running processes (including restarted instances via `ProcessIdentity`).
//! - Evaluates conditional triggers (CPU %, Memory MiB, duration, background-only) and cooldowns.
//! - Applies priority, CPU Sets, working set cleaning, and optional power plan switches idempotently.
//! - Restores original values on rule disable/delete ONLY when OS state still matches what we applied.
//! - Drives `DynamicCpuScheduler` (ProBalance-inspired) with Dry Run preview support.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use optimizer_common::DynamicSchedulerSettings;
use optimizer_core::{
    cpu_sets_equal, detect_rule_conflicts, find_matching_rules, DynamicCpuScheduler,
    DynamicSchedulerSnapshot, MemoryPlatform, MetricStatus, OperationLogEntry, PowerPlatform,
    PriorityClass, ProcessIdentity, ProcessInfo, ProcessPlatform, ProcessRule, RuleConflict,
    RulePowerOverrideSnapshot, SavedProcessState, SchedulerAction, SchedulerProcessSample,
};
use optimizer_memory::MemoryManager;
use optimizer_process::ProcessManager;
use parking_lot::Mutex;

#[derive(Debug, Clone)]
struct AppliedRuleRecord {
    rule_name: String,
    identity: ProcessIdentity,
    process_name: String,
    original_priority: Option<PriorityClass>,
    applied_priority: Option<PriorityClass>,
    original_cpu_sets: Option<Vec<u32>>,
    applied_cpu_sets: Option<Vec<u32>>,
    original_efficiency_mode: Option<bool>,
    applied_efficiency_mode: Option<bool>,
}

#[derive(Debug, Clone)]
struct ActivePowerOverride {
    rule_id: String,
    previous_plan_guid: String,
    trigger_identity: ProcessIdentity,
}

struct EngineInner {
    rules: Vec<ProcessRule>,
    /// Keyed by `(ProcessIdentity, rule_id)` for idempotent execution and process-restart re-application.
    applied: HashMap<(ProcessIdentity, String), AppliedRuleRecord>,
    /// Tracks when a process first satisfied a rule's sustained condition (monotonic ms).
    condition_since_mono_ms: HashMap<(ProcessIdentity, String), u64>,
    /// Tracks last execution time per `(ProcessIdentity, rule_id)` for cooldown enforcement (monotonic ms).
    last_executed_mono_ms: HashMap<(ProcessIdentity, String), u64>,
    /// Tracks power plan changed by a rule so it can be restored when the process exits.
    active_power_override: Option<ActivePowerOverride>,
    scheduler: DynamicCpuScheduler,
}

/// Independent GUI-decoupled rule and dynamic scheduling execution engine.
pub struct RuleEngine {
    self_pid: u32,
    inner: Mutex<EngineInner>,
}

impl Default for RuleEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl RuleEngine {
    pub fn new() -> Self {
        Self {
            self_pid: std::process::id(),
            inner: Mutex::new(EngineInner {
                rules: Vec::new(),
                applied: HashMap::new(),
                condition_since_mono_ms: HashMap::new(),
                last_executed_mono_ms: HashMap::new(),
                active_power_override: None,
                scheduler: DynamicCpuScheduler::new(),
            }),
        }
    }

    /// Rehydrates a persisted rule power-plan override after a service restart so that if the
    /// triggering process already exited, the original Windows power plan is restored cleanly.
    pub fn restore_persisted_power_override(&self, snapshot: RulePowerOverrideSnapshot) {
        self.inner.lock().active_power_override = Some(ActivePowerOverride {
            rule_id: snapshot.rule_id,
            previous_plan_guid: snapshot.previous_plan_guid,
            trigger_identity: snapshot.trigger_identity,
        });
    }

    /// Returns the currently active rule power-plan override snapshot for crash-safe persistence.
    pub fn power_override_snapshot(&self) -> Option<RulePowerOverrideSnapshot> {
        self.inner
            .lock()
            .active_power_override
            .as_ref()
            .map(|ov| RulePowerOverrideSnapshot {
                rule_id: ov.rule_id.clone(),
                previous_plan_guid: ov.previous_plan_guid.clone(),
                trigger_identity: ov.trigger_identity,
            })
    }

    /// Replaces active ruleset; for any rule disabled or removed, restores processes ONLY if
    /// their current OS priority / CPU Sets still match what that rule applied (Section 4.2).
    pub fn sync_rules<P: ProcessPlatform>(
        &self,
        new_rules: Vec<ProcessRule>,
        platform: &Arc<P>,
        process_mgr: &ProcessManager<P>,
    ) -> Vec<OperationLogEntry> {
        let mut logs = Vec::new();
        let enabled_ids: HashSet<String> = new_rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.rule_id.clone())
            .collect();

        let to_restore: Vec<AppliedRuleRecord> = {
            let mut g = self.inner.lock();
            g.rules = new_rules;
            let mut removed = Vec::new();
            g.applied.retain(|(_, rid), rec| {
                if enabled_ids.contains(rid) {
                    true
                } else {
                    removed.push(rec.clone());
                    false
                }
            });
            g.condition_since_mono_ms
                .retain(|(_, rid), _| enabled_ids.contains(rid));
            removed
        };

        for rec in to_restore {
            let mut restored_fields = Vec::new();

            if let (Some(orig), Some(applied)) = (rec.original_priority, rec.applied_priority)
                && let Ok(curr) = platform.get_priority(rec.identity)
                    && curr == applied
                        && let Ok(verified) = platform.set_priority(rec.identity, orig) {
                            restored_fields.push(format!("priority->{}", verified.as_str()));
                        }

            if let (Some(orig_sets), Some(applied_sets)) =
                (&rec.original_cpu_sets, &rec.applied_cpu_sets)
                && let Ok(curr) = platform.get_cpu_affinity(rec.identity)
                    && cpu_sets_equal(&curr.cpu_set_ids, applied_sets)
                        && let Ok(verified) = platform.set_cpu_sets(rec.identity, orig_sets) {
                            restored_fields.push(format!("cpu_sets->{:?}", verified.cpu_set_ids));
                        }

            if let (Some(orig_eco), Some(applied_eco)) =
                (rec.original_efficiency_mode, rec.applied_efficiency_mode)
                && let Ok(curr) = platform.get_efficiency_mode(rec.identity)
                    && curr == applied_eco
                        && let Ok(verified) = platform.set_efficiency_mode(rec.identity, orig_eco) {
                            restored_fields.push(format!("eco_qos->{verified}"));
                        }

            process_mgr.set_process_annotations(rec.identity, None, false);

            if !restored_fields.is_empty() {
                let mut log = OperationLogEntry::new("rule", "restore_on_disable", "rule_engine");
                log.target_pid = Some(rec.identity.pid);
                log.target_process = Some(rec.process_name);
                log.before_value = Some(format!("rule:{}", rec.rule_name));
                log.after_value = Some(restored_fields.join(", "));
                logs.push(log);
            }
        }

        logs
    }

    /// Returns current rules snapshot.
    pub fn list_rules(&self) -> Vec<ProcessRule> {
        self.inner.lock().rules.clone()
    }

    /// Detects overlapping conflicting enabled rules.
    pub fn detect_conflicts(&self) -> Vec<RuleConflict> {
        detect_rule_conflicts(&self.inner.lock().rules)
    }

    /// Returns diagnostic snapshot of the ProBalance-inspired dynamic CPU scheduler.
    pub fn scheduler_snapshot(
        &self,
        settings: &DynamicSchedulerSettings,
    ) -> DynamicSchedulerSnapshot {
        self.inner.lock().scheduler.snapshot(settings)
    }

    /// Evaluates one periodic tick of automated rules + dynamic CPU load scheduling
    /// using strictly monotonic `mono_ms` and explicit `MetricStatus<f32>` system CPU health.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_tick<P, M, W>(
        &self,
        mono_ms: u64,
        system_cpu: &MetricStatus<f32>,
        processes: &[ProcessInfo],
        rules_auto_apply: bool,
        scheduler_settings: &DynamicSchedulerSettings,
        override_foreground_pid: Option<u32>,
        platform: &Arc<P>,
        power_platform: &Arc<W>,
        process_mgr: &ProcessManager<P>,
        memory_mgr: &MemoryManager<M>,
    ) -> (Vec<OperationLogEntry>, Vec<SavedProcessState>)
    where
        P: ProcessPlatform,
        M: MemoryPlatform,
        W: PowerPlatform,
    {
        let mut logs = Vec::new();
        let mut saved_states = Vec::new();

        let live_ids: HashSet<ProcessIdentity> = processes.iter().map(|p| p.identity).collect();
        let pid_to_name: HashMap<u32, &str> =
            processes.iter().map(|p| (p.pid, p.name.as_str())).collect();
        let foreground_pid = override_foreground_pid.or_else(|| platform.get_foreground_pid());

        // 1. Prune exited process instances and restore rule power plan if trigger process exited.
        let power_to_restore = {
            let mut g = self.inner.lock();
            g.applied.retain(|(id, _), _| live_ids.contains(id));
            g.condition_since_mono_ms
                .retain(|(id, _), _| live_ids.contains(id));
            g.last_executed_mono_ms
                .retain(|(id, _), _| live_ids.contains(id));

            if let Some(ov) = &g.active_power_override {
                if !live_ids.contains(&ov.trigger_identity) {
                    g.active_power_override.take()
                } else {
                    None
                }
            } else {
                None
            }
        };

        if let Some(ov) = power_to_restore {
            let mut log = OperationLogEntry::new("rule", "restore_power_plan", "rule_engine");
            log.target_pid = Some(ov.trigger_identity.pid);
            log.after_value = Some(ov.previous_plan_guid.clone());
            if let Err(e) = power_platform.set_active_power_plan(&ov.previous_plan_guid) {
                log.success = false;
                log.error_message = Some(e.to_string());
            }
            logs.push(log);
        }

        // 2. Evaluate persistent process automation rules.
        if rules_auto_apply {
            let rules_snapshot = self.inner.lock().rules.clone();

            for proc_info in processes {
                if proc_info.is_protected
                    || proc_info.is_critical
                    || proc_info.pid == self.self_pid
                {
                    continue;
                }

                let parent_name = pid_to_name.get(&proc_info.parent_pid).copied();
                let matched = find_matching_rules(&rules_snapshot, proc_info, parent_name);

                // Pick highest-specificity rule to avoid conflicting applications on the same process.
                let Some(rule) = matched.first().copied() else {
                    continue;
                };

                let key = (proc_info.identity, rule.rule_id.clone());

                // Check conditional constraints & duration.
                let is_fg = foreground_pid.map(|fg| fg == proc_info.pid).unwrap_or(false);
                if !condition_satisfied(proc_info, &rule.condition, is_fg) {
                    self.inner.lock().condition_since_mono_ms.remove(&key);
                    continue;
                }

                if rule.condition.duration_secs > 0 {
                    let mut g = self.inner.lock();
                    let since = *g.condition_since_mono_ms.entry(key.clone()).or_insert(mono_ms);
                    if mono_ms.saturating_sub(since) < rule.condition.duration_secs.saturating_mul(1000) {
                        continue;
                    }
                }

                // Idempotency & cooldown check.
                {
                    let g = self.inner.lock();
                    let already_applied = g.applied.contains_key(&key);
                    let in_cooldown = g
                        .last_executed_mono_ms
                        .get(&key)
                        .map(|&ts| mono_ms.saturating_sub(ts) < rule.cooldown_secs.saturating_mul(1000))
                        .unwrap_or(false);

                    // For static priority/CPU sets rules, once applied to this ProcessIdentity,
                    // don't reapply unless state drifted or periodic memory cleaning is enabled.
                    if already_applied && (!rule.memory_cleaning_enabled || in_cooldown) {
                        continue;
                    }
                    if in_cooldown {
                        continue;
                    }
                }

                let mut applied_priority: Option<PriorityClass> = None;
                let mut original_priority: Option<PriorityClass> = None;
                let mut applied_cpu_sets: Option<Vec<u32>> = None;
                let mut original_cpu_sets: Option<Vec<u32>> = None;
                let mut applied_efficiency_mode: Option<bool> = None;
                let mut original_efficiency_mode: Option<bool> = None;
                let mut did_anything = false;

                // Apply priority if configured and differs from current OS value.
                if let Some(target_prio) = rule.priority
                    && !target_prio.is_dangerous() && proc_info.priority != Some(target_prio) {
                        original_priority = proc_info.priority;
                        match process_mgr.set_priority(
                            proc_info.pid,
                            target_prio,
                            false,
                            &format!("rule:{}", rule.rule_id),
                            "rule_engine",
                        ) {
                            Ok((verified, mut log, saved)) => {
                                log.category = "rule".to_string();
                                log.action = format!("rule_apply_priority ({})", rule.rule_name);
                                logs.push(log);
                                if let Some(s) = saved {
                                    saved_states.push(s);
                                }
                                applied_priority = Some(verified);
                                did_anything = true;
                            }
                            Err(err) => {
                                let mut log = OperationLogEntry::new(
                                    "rule",
                                    format!("rule_apply_priority ({})", rule.rule_name),
                                    "rule_engine",
                                );
                                log.target_pid = Some(proc_info.pid);
                                log.target_process = Some(proc_info.name.clone());
                                log.success = false;
                                log.error_message = Some(err.to_string());
                                logs.push(log);
                            }
                        }
                    }

                // Apply CPU Sets if configured and differs from current OS value (order-insensitive).
                if let Some(target_sets) = &rule.cpu_sets
                    && !target_sets.is_empty() && !cpu_sets_equal(&proc_info.cpu_sets, target_sets) {
                        original_cpu_sets = Some(proc_info.cpu_sets.clone());
                        match process_mgr.set_cpu_sets(
                            proc_info.pid,
                            target_sets,
                            &format!("rule:{}", rule.rule_id),
                            "rule_engine",
                        ) {
                            Ok((verified, mut log, saved)) => {
                                log.category = "rule".to_string();
                                log.action = format!("rule_apply_cpu_sets ({})", rule.rule_name);
                                logs.push(log);
                                if let Some(s) = saved {
                                    saved_states.push(s);
                                }
                                applied_cpu_sets = Some(verified.cpu_set_ids);
                                did_anything = true;
                            }
                            Err(err) => {
                                let mut log = OperationLogEntry::new(
                                    "rule",
                                    format!("rule_apply_cpu_sets ({})", rule.rule_name),
                                    "rule_engine",
                                );
                                log.target_pid = Some(proc_info.pid);
                                log.target_process = Some(proc_info.name.clone());
                                log.success = false;
                                log.error_message = Some(err.to_string());
                                logs.push(log);
                            }
                        }
                    }

                // Apply EcoQoS Efficiency Mode if configured and differs from current OS value.
                if let Some(target_eco) = rule.efficiency_mode
                    && proc_info.efficiency_mode != Some(target_eco)
                {
                    original_efficiency_mode = proc_info.efficiency_mode;
                    match process_mgr.set_efficiency_mode(
                        proc_info.pid,
                        target_eco,
                        &format!("rule:{}", rule.rule_id),
                        "rule_engine",
                    ) {
                        Ok((verified, mut log, saved)) => {
                            log.category = "rule".to_string();
                            log.action = format!("rule_apply_efficiency_mode ({})", rule.rule_name);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            applied_efficiency_mode = Some(verified);
                            did_anything = true;
                        }
                        Err(err) => {
                            let mut log = OperationLogEntry::new(
                                "rule",
                                format!("rule_apply_efficiency_mode ({})", rule.rule_name),
                                "rule_engine",
                            );
                            log.target_pid = Some(proc_info.pid);
                            log.target_process = Some(proc_info.name.clone());
                            log.success = false;
                            log.error_message = Some(err.to_string());
                            logs.push(log);
                        }
                    }
                }

                // Optional working set cleaning triggered by rule.
                if rule.memory_cleaning_enabled {
                    let (_res, mut log) = memory_mgr.clean_process_working_set(
                        proc_info.identity,
                        &proc_info.name,
                        proc_info.is_critical,
                        true,
                        "rule_engine",
                    );
                    log.category = "rule".to_string();
                    log.action = format!("rule_memory_clean ({})", rule.rule_name);
                    logs.push(log);
                    did_anything = true;
                }

                // Optional Windows Power Plan switch when process launches.
                if let Some(target_guid) = rule.power_plan_guid.as_deref().filter(|s| !s.is_empty())
                {
                    let already_set = self
                        .inner
                        .lock()
                        .active_power_override
                        .as_ref()
                        .map(|ov| ov.rule_id == rule.rule_id)
                        .unwrap_or(false);
                    if !already_set
                        && let Ok(prev_guid) = power_platform.get_active_power_plan()
                            && !prev_guid.eq_ignore_ascii_case(target_guid) {
                                let mut log = OperationLogEntry::new(
                                    "rule",
                                    format!("rule_power_plan ({})", rule.rule_name),
                                    "rule_engine",
                                );
                                log.target_pid = Some(proc_info.pid);
                                log.target_process = Some(proc_info.name.clone());
                                log.before_value = Some(prev_guid.clone());
                                match power_platform.set_active_power_plan(target_guid) {
                                    Ok(active) => {
                                        log.after_value = Some(active);
                                        if rule.restore_on_exit {
                                            self.inner.lock().active_power_override =
                                                Some(ActivePowerOverride {
                                                    rule_id: rule.rule_id.clone(),
                                                    previous_plan_guid: prev_guid,
                                                    trigger_identity: proc_info.identity,
                                                });
                                        }
                                        did_anything = true;
                                    }
                                    Err(err) => {
                                        log.success = false;
                                        log.error_message = Some(err.to_string());
                                    }
                                }
                                logs.push(log);
                            }
                }

                // Record rule application state (even if OS state already matched desired config,
                // so we remain idempotent and mark process as rule-managed).
                let mut g = self.inner.lock();
                g.last_executed_mono_ms.insert(key.clone(), mono_ms);
                g.applied.entry(key).or_insert_with(|| AppliedRuleRecord {
                    rule_name: rule.rule_name.clone(),
                    identity: proc_info.identity,
                    process_name: proc_info.name.clone(),
                    original_priority,
                    applied_priority,
                    original_cpu_sets,
                    applied_cpu_sets,
                    original_efficiency_mode,
                    applied_efficiency_mode,
                });
                drop(g);

                if did_anything || proc_info.managed_by_rule.is_none() {
                    process_mgr.set_process_annotations(
                        proc_info.identity,
                        Some(rule.rule_name.clone()),
                        proc_info.throttled_by_scheduler,
                    );
                }
            }
        }

        // 3. Evaluate independent ProBalance-inspired Dynamic CPU Scheduler.
        let samples: Vec<SchedulerProcessSample> = processes
            .iter()
            .map(|p| SchedulerProcessSample {
                identity: p.identity,
                name: p.name.clone(),
                cpu_usage_normalized_pct: p.cpu_usage_normalized_pct,
                current_priority: p.priority,
                is_protected: p.is_protected,
                is_critical: p.is_critical,
            })
            .collect();

        let actions = self.inner.lock().scheduler.evaluate(
            mono_ms,
            system_cpu,
            foreground_pid,
            self.self_pid,
            &samples,
            scheduler_settings,
        );

        for action in actions {
            match action {
                SchedulerAction::Throttle {
                    identity,
                    process_name,
                    original_priority,
                    target_priority,
                    dry_run,
                    reason,
                } => {
                    let mut log =
                        OperationLogEntry::new("scheduler", "dynamic_throttle", "dynamic_scheduler");
                    log.target_pid = Some(identity.pid);
                    log.target_process = Some(process_name);
                    log.before_value = Some(original_priority.as_str().to_string());
                    log.after_value = Some(format!("{} ({reason})", target_priority.as_str()));
                    log.dry_run = dry_run;

                    if !dry_run {
                        match process_mgr.set_priority(
                            identity.pid,
                            target_priority,
                            false,
                            "scheduler",
                            "dynamic_scheduler",
                        ) {
                            Ok((verified, _, saved)) => {
                                log.after_value = Some(format!("{} ({reason})", verified.as_str()));
                                if let Some(s) = saved {
                                    saved_states.push(s);
                                }
                            }
                            Err(err) => {
                                log.success = false;
                                log.error_message = Some(err.to_string());
                            }
                        }
                    }

                    process_mgr.set_process_annotations(identity, None, true);
                    logs.push(log);
                }
                SchedulerAction::Restore {
                    identity,
                    process_name,
                    restore_priority,
                    dry_run,
                    reason,
                    ..
                } => {
                    let mut log =
                        OperationLogEntry::new("scheduler", "dynamic_restore", "dynamic_scheduler");
                    log.target_pid = Some(identity.pid);
                    log.target_process = Some(process_name);
                    log.after_value = Some(format!("{} ({reason})", restore_priority.as_str()));
                    log.dry_run = dry_run;

                    if !dry_run
                        && let Err(err) = platform.set_priority(identity, restore_priority) {
                            log.success = false;
                            log.error_message = Some(err.to_string());
                        }

                    process_mgr.set_process_annotations(identity, None, false);
                    logs.push(log);
                }
            }
        }

        (logs, saved_states)
    }
}

fn condition_satisfied(
    proc_info: &ProcessInfo,
    cond: &optimizer_core::RuleCondition,
    is_foreground: bool,
) -> bool {
    if cond.only_when_background && is_foreground {
        return false;
    }
    if let Some(min_cpu) = cond.min_cpu_pct
        && proc_info.cpu_usage_normalized_pct < min_cpu {
            return false;
        }
    if let Some(min_mem_mb) = cond.min_memory_mb
        && proc_info.working_set_bytes < min_mem_mb.saturating_mul(1024 * 1024) {
            return false;
        }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{
        CpuAffinityInfo, PowerPlanInfo, ProcessMemorySnapshot, ProcessStatus, RawProcessSample,
        SystemMemoryInfo,
    };

    struct TestPlatform {
        priority: Mutex<HashMap<u32, PriorityClass>>,
        creation_time: Mutex<u64>,
    }

    impl TestPlatform {
        fn new() -> Self {
            let mut m = HashMap::new();
            m.insert(777, PriorityClass::Normal);
            Self {
                priority: Mutex::new(m),
                creation_time: Mutex::new(10_000),
            }
        }

        fn simulate_restart(&self) {
            *self.creation_time.lock() += 50_000;
            self.priority.lock().insert(777, PriorityClass::Normal);
        }
    }

    impl ProcessPlatform for TestPlatform {
        fn enumerate_processes(&self) -> optimizer_common::Result<Vec<RawProcessSample>> {
            let ct = *self.creation_time.lock();
            let prio = self.priority.lock().get(&777).copied();
            Ok(vec![RawProcessSample {
                identity: ProcessIdentity::new(777, ct),
                parent_pid: 1,
                name: "render.exe".into(),
                exe_path: Some("C:\\Tools\\render.exe".into()),
                start_time_unix_ms: Some(1_700_000_000_000),
                kernel_time_100ns: 100,
                user_time_100ns: 100,
                working_set_bytes: 200 * 1024 * 1024,
                peak_working_set_bytes: 200 * 1024 * 1024,
                private_bytes: 180 * 1024 * 1024,
                pagefile_usage_bytes: 180 * 1024 * 1024,
                thread_count: 8,
                handle_count: 100,
                priority: prio,
                efficiency_mode: Some(false),
                cpu_sets: vec![],
                affinity_mask: Some(0xFF),
                username: Some("USER".into()),
                user_sid: Some("S-1-5-21-1000-1001".into()),
                session_id: Some(1),
                is_elevated: Some(false),
                is_critical: false,
                access_limited: false,
                status: ProcessStatus::Running,
            }])
        }
        fn get_priority(&self, id: ProcessIdentity) -> optimizer_common::Result<PriorityClass> {
            Ok(*self.priority.lock().get(&id.pid).unwrap())
        }
        fn set_priority(
            &self,
            id: ProcessIdentity,
            p: PriorityClass,
        ) -> optimizer_common::Result<PriorityClass> {
            self.priority.lock().insert(id.pid, p);
            Ok(p)
        }
        fn get_cpu_affinity(&self, _id: ProcessIdentity) -> optimizer_common::Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: vec![],
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: optimizer_core::CpuAffinityMode::Unrestricted,
                fallback_reason: None,
            })
        }
        fn set_cpu_sets(
            &self,
            _id: ProcessIdentity,
            ids: &[u32],
        ) -> optimizer_common::Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: ids.to_vec(),
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: optimizer_core::CpuAffinityMode::CpuSets,
                fallback_reason: None,
            })
        }
        fn terminate_process(&self, _id: ProcessIdentity) -> optimizer_common::Result<()> {
            Ok(())
        }
        fn suspend_process(
            &self,
            _id: ProcessIdentity,
        ) -> optimizer_common::Result<optimizer_core::ThreadOperationResult> {
            Ok(optimizer_core::ThreadOperationResult {
                total_threads: 1,
                succeeded: 1,
                failed: 0,
                skipped: 0,
                complete: true,
                status: optimizer_core::OperationStatus::Success,
                error_summary: None,
            })
        }
        fn resume_process(
            &self,
            _id: ProcessIdentity,
        ) -> optimizer_common::Result<optimizer_core::ThreadOperationResult> {
            Ok(optimizer_core::ThreadOperationResult {
                total_threads: 1,
                succeeded: 1,
                failed: 0,
                skipped: 0,
                complete: true,
                status: optimizer_core::OperationStatus::Success,
                error_summary: None,
            })
        }
        fn open_process_folder(&self, _exe: &str) -> optimizer_common::Result<()> {
            Ok(())
        }
        fn get_foreground_pid(&self) -> Option<u32> {
            None
        }
        fn is_current_process_elevated(&self) -> bool {
            false
        }
    }

    impl MemoryPlatform for TestPlatform {
        fn query_system_memory(&self) -> optimizer_common::Result<SystemMemoryInfo> {
            unreachable!()
        }
        fn query_process_memory(
            &self,
            id: ProcessIdentity,
        ) -> optimizer_common::Result<ProcessMemorySnapshot> {
            Ok(ProcessMemorySnapshot {
                identity: id,
                name: "render.exe".into(),
                working_set_bytes: 100,
                peak_working_set_bytes: 100,
                private_bytes: 100,
                pagefile_usage_bytes: 100,
                quota_paged_pool_usage: 0,
                quota_nonpaged_pool_usage: 0,
                page_fault_count: 0,
            })
        }
        fn empty_working_set(&self, _id: ProcessIdentity) -> optimizer_common::Result<()> {
            Ok(())
        }
    }

    impl PowerPlatform for TestPlatform {
        fn list_power_plans(&self) -> optimizer_common::Result<Vec<PowerPlanInfo>> {
            Ok(vec![])
        }
        fn get_active_power_plan(&self) -> optimizer_common::Result<String> {
            Ok("381B4222-F694-41F0-9685-FF5BB260DF2E".into())
        }
        fn set_active_power_plan(&self, guid: &str) -> optimizer_common::Result<String> {
            Ok(guid.to_string())
        }
    }

    #[test]
    fn reapplies_rule_after_process_restart_and_restores_on_disable() {
        let plat = Arc::new(TestPlatform::new());
        let proc_mgr = ProcessManager::new(Arc::clone(&plat), 8);
        let mem_mgr = MemoryManager::new(Arc::clone(&plat));
        let engine = RuleEngine::new();

        let mut rule = ProcessRule::new("Render BelowNormal", "render.exe");
        rule.priority = Some(PriorityClass::BelowNormal);
        engine.sync_rules(vec![rule.clone()], &plat, &proc_mgr);

        // Tick 1: rule applies BelowNormal
        proc_mgr.refresh().unwrap();
        let procs = proc_mgr.list_processes();
        let (logs1, _) = engine.evaluate_tick(
            1000,
            &MetricStatus::Valid(30.0),
            &procs,
            true,
            &DynamicSchedulerSettings::default(),
            None,
            &plat,
            &plat,
            &proc_mgr,
            &mem_mgr,
        );
        assert_eq!(logs1.len(), 1);
        assert_eq!(*plat.priority.lock().get(&777).unwrap(), PriorityClass::BelowNormal);

        // Tick 2 (same process instance): idempotent -> no duplicate action
        proc_mgr.refresh().unwrap();
        let procs2 = proc_mgr.list_processes();
        let (logs2, _) = engine.evaluate_tick(
            2000,
            &MetricStatus::Valid(30.0),
            &procs2,
            true,
            &DynamicSchedulerSettings::default(),
            None,
            &plat,
            &plat,
            &proc_mgr,
            &mem_mgr,
        );
        assert!(logs2.is_empty());

        // Simulate process restart (same PID, new creation_time_100ns, reset to Normal)
        plat.simulate_restart();
        proc_mgr.refresh().unwrap();
        let procs3 = proc_mgr.list_processes();
        let (logs3, _) = engine.evaluate_tick(
            3000,
            &MetricStatus::Valid(30.0),
            &procs3,
            true,
            &DynamicSchedulerSettings::default(),
            None,
            &plat,
            &plat,
            &proc_mgr,
            &mem_mgr,
        );
        assert_eq!(logs3.len(), 1);
        assert_eq!(*plat.priority.lock().get(&777).unwrap(), PriorityClass::BelowNormal);

        // Disable rule -> restores Normal since process still holds BelowNormal
        let mut disabled = rule;
        disabled.enabled = false;
        let restore_logs = engine.sync_rules(vec![disabled], &plat, &proc_mgr);
        assert_eq!(restore_logs.len(), 1);
        assert_eq!(*plat.priority.lock().get(&777).unwrap(), PriorityClass::Normal);
    }
}
