//! Stateful `ProcessManager` coordinating enumeration, delta updates, guarded mutations,
//! read-back verification, and original-state rollback tracking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use optimizer_common::{
    is_critical_pid, is_protected_process_name, utc_now_ms, validate_process_action,
    MonotonicClock, OptimizerError, ProcessActionKind, Result,
};
use optimizer_core::{
    cpu_sets_equal, CpuAffinityInfo, CpuAffinityMode, OperationLogEntry, PriorityClass,
    ProcessDeltaUpdate, ProcessDetail, ProcessIdentity, ProcessInfo, ProcessPlatform,
    ProcessStatus, SavedProcessState,
};
use parking_lot::RwLock;

use crate::cpu_calc::ProcessCpuTracker;

struct ManagerState {
    tracker: ProcessCpuTracker,
    processes: HashMap<ProcessIdentity, ProcessInfo>,
    saved_states: HashMap<ProcessIdentity, SavedProcessState>,
    has_refreshed: bool,
}

/// Manages live process state, incremental deltas, safe mutations, and rollback history.
pub struct ProcessManager<P: ProcessPlatform> {
    platform: Arc<P>,
    self_pid: u32,
    clock: MonotonicClock,
    state: RwLock<ManagerState>,
}

impl<P: ProcessPlatform> ProcessManager<P> {
    pub fn new(platform: Arc<P>, logical_cpus: u32) -> Self {
        Self {
            platform,
            self_pid: std::process::id(),
            clock: MonotonicClock::new(),
            state: RwLock::new(ManagerState {
                tracker: ProcessCpuTracker::new(logical_cpus),
                processes: HashMap::with_capacity(256),
                saved_states: HashMap::new(),
                has_refreshed: false,
            }),
        }
    }

    /// Loads previously persisted rollback states (e.g., after service restart).
    pub fn load_saved_states(&self, states: Vec<SavedProcessState>) {
        let mut guard = self.state.write();
        for s in states {
            guard.saved_states.insert(s.identity, s);
        }
    }

    /// Refreshes all running processes from the OS and produces an incremental `ProcessDeltaUpdate`.
    pub fn refresh(&self) -> Result<ProcessDeltaUpdate> {
        let raw_samples = self.platform.enumerate_processes()?;
        let mono_ms = self.clock.now_ms();
        let wall_ms = utc_now_ms();

        let mut guard = self.state.write();
        let is_first = !guard.has_refreshed;
        let mut live_ids = HashSet::with_capacity(raw_samples.len());
        let mut updated = Vec::new();

        for raw in raw_samples {
            let id = raw.identity;
            live_ids.insert(id);

            let cpu = guard.tracker.record_sample(
                id,
                raw.kernel_time_100ns,
                raw.user_time_100ns,
                raw.working_set_bytes,
                raw.private_bytes,
                mono_ms,
                wall_ms,
            );

            let is_protected = raw.is_critical
                || is_critical_pid(id.pid)
                || is_protected_process_name(&raw.name)
                || id.pid == self.self_pid;

            let prev_opt = guard.processes.get(&id);
            let managed_by_rule = prev_opt.and_then(|p| p.managed_by_rule.clone());
            let throttled_by_scheduler = prev_opt.map(|p| p.throttled_by_scheduler).unwrap_or(false);

            let info = ProcessInfo {
                identity: id,
                pid: id.pid,
                parent_pid: raw.parent_pid,
                name: raw.name,
                exe_path: raw.exe_path,
                start_time_unix_ms: raw.start_time_unix_ms,
                cpu_usage_normalized_pct: cpu.normalized_pct,
                cpu_usage_single_core_pct: cpu.single_core_pct,
                working_set_bytes: raw.working_set_bytes,
                peak_working_set_bytes: raw.peak_working_set_bytes,
                private_bytes: raw.private_bytes,
                pagefile_usage_bytes: raw.pagefile_usage_bytes,
                thread_count: raw.thread_count,
                handle_count: raw.handle_count,
                priority: raw.priority,
                efficiency_mode: raw.efficiency_mode,
                cpu_sets: raw.cpu_sets,
                affinity_mask: raw.affinity_mask,
                username: raw.username,
                user_sid: raw.user_sid,
                session_id: raw.session_id,
                is_elevated: raw.is_elevated,
                is_critical: raw.is_critical,
                is_protected,
                access_limited: raw.access_limited,
                status: raw.status,
                managed_by_rule,
                throttled_by_scheduler,
            };

            let changed = match prev_opt {
                None => true,
                Some(old) => process_meaningfully_changed(old, &info),
            };

            if is_first || changed {
                updated.push(info.clone());
            }
            guard.processes.insert(id, info);
        }

        let mut removed = Vec::new();
        guard.processes.retain(|id, _| {
            if live_ids.contains(id) {
                true
            } else {
                removed.push(*id);
                false
            }
        });
        guard.tracker.prune_exited(&live_ids);
        guard.saved_states.retain(|id, _| live_ids.contains(id));
        guard.has_refreshed = true;

        Ok(ProcessDeltaUpdate {
            updated,
            removed,
            total_count: guard.processes.len(),
            timestamp_ms: wall_ms,
            full_sync: is_first,
        })
    }

    /// Returns a snapshot of all currently tracked processes.
    pub fn list_processes(&self) -> Vec<ProcessInfo> {
        self.state.read().processes.values().cloned().collect()
    }

    /// Resolves a live `ProcessInfo` by PID (picking the active instance).
    pub fn find_by_pid(&self, pid: u32) -> Option<ProcessInfo> {
        self.state
            .read()
            .processes
            .values()
            .find(|p| p.pid == pid)
            .cloned()
    }

    /// Returns detailed view including CPU history and saved rollback baseline.
    pub fn get_process_detail(
        &self,
        pid: u32,
        matching_rule_ids: Vec<String>,
    ) -> Result<ProcessDetail> {
        let guard = self.state.read();
        let info = guard
            .processes
            .values()
            .find(|p| p.pid == pid)
            .cloned()
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        let cpu_history = guard.tracker.get_history(&info.identity);
        let saved = guard.saved_states.get(&info.identity);

        Ok(ProcessDetail {
            info,
            cpu_history,
            original_priority: saved.and_then(|s| s.original_priority),
            original_cpu_sets: saved.and_then(|s| s.original_cpu_sets.clone()),
            matching_rule_ids,
        })
    }

    /// Updates rule/scheduler status annotations on a tracked process for UI visibility.
    pub fn set_process_annotations(
        &self,
        identity: ProcessIdentity,
        managed_by_rule: Option<String>,
        throttled_by_scheduler: bool,
    ) {
        let mut guard = self.state.write();
        if let Some(p) = guard.processes.get_mut(&identity) {
            p.managed_by_rule = managed_by_rule;
            p.throttled_by_scheduler = throttled_by_scheduler;
        }
    }

    /// Changes process priority with safety checks, explicit RealTime confirmation,
    /// rollback snapshot recording, and mandatory OS read-back verification.
    pub fn set_priority(
        &self,
        pid: u32,
        target_priority: PriorityClass,
        confirm_dangerous_realtime: bool,
        source: &str,
        actor: &str,
    ) -> Result<(PriorityClass, OperationLogEntry, Option<SavedProcessState>)> {
        if target_priority.is_dangerous() && !confirm_dangerous_realtime {
            return Err(OptimizerError::InvalidArgument(
                "Setting RealTime priority requires explicit high-risk user confirmation"
                    .to_string(),
            ));
        }

        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::SetPriority,
        )?;

        let before = self
            .platform
            .get_priority(proc_info.identity)
            .ok()
            .or(proc_info.priority);

        let mut log = OperationLogEntry::new("process", "set_priority", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name.clone());
        log.before_value = before.map(|p| p.as_str().to_string());

        match self.platform.set_priority(proc_info.identity, target_priority) {
            Ok(verified) => {
                log.after_value = Some(verified.as_str().to_string());
                log.success = true;

                let saved_snapshot = {
                    let mut guard = self.state.write();
                    if let Some(p) = guard.processes.get_mut(&proc_info.identity) {
                        p.priority = Some(verified);
                    }
                    let entry = guard
                        .saved_states
                        .entry(proc_info.identity)
                        .or_insert_with(|| SavedProcessState {
                            identity: proc_info.identity,
                            process_name: proc_info.name.clone(),
                            original_priority: before,
                            applied_priority: Some(verified),
                            original_cpu_sets: None,
                            applied_cpu_sets: None,
                            original_efficiency_mode: None,
                            applied_efficiency_mode: None,
                            source: source.to_string(),
                            saved_at_ms: chrono::Utc::now().timestamp_millis(),
                        });
                    if entry.original_priority.is_none() {
                        entry.original_priority = before;
                    }
                    entry.applied_priority = Some(verified);
                    Some(entry.clone())
                };

                Ok((verified, log, saved_snapshot))
            }
            Err(err) => {
                log.success = false;
                log.error_message = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Sets process CPU Sets (or resets when `cpu_set_ids` is empty) with OS verification.
    pub fn set_cpu_sets(
        &self,
        pid: u32,
        cpu_set_ids: &[u32],
        source: &str,
        actor: &str,
    ) -> Result<(CpuAffinityInfo, OperationLogEntry, Option<SavedProcessState>)> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::SetCpuSets,
        )?;

        let before = self
            .platform
            .get_cpu_affinity(proc_info.identity)
            .map(|a| a.cpu_set_ids)
            .unwrap_or_else(|_| proc_info.cpu_sets.clone());

        let mut log = OperationLogEntry::new("process", "set_cpu_sets", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name.clone());
        log.before_value = Some(format!("{before:?}"));

        match self.platform.set_cpu_sets(proc_info.identity, cpu_set_ids) {
            Ok(verified) => {
                log.after_value = Some(if verified.mode == CpuAffinityMode::LegacyAffinityFallback {
                    let mask_str = verified
                        .legacy_mask
                        .map(|m| format!("0x{m:X}"))
                        .unwrap_or_else(|| "unknown".to_string());
                    format!("legacy_affinity_fallback (mask={mask_str})")
                } else {
                    format!("{:?}", verified.cpu_set_ids)
                });
                log.success = true;

                let saved_snapshot = {
                    let mut guard = self.state.write();
                    if let Some(p) = guard.processes.get_mut(&proc_info.identity) {
                        p.cpu_sets = verified.cpu_set_ids.clone();
                        p.affinity_mask = verified.legacy_mask;
                    }
                    let entry = guard
                        .saved_states
                        .entry(proc_info.identity)
                        .or_insert_with(|| SavedProcessState {
                            identity: proc_info.identity,
                            process_name: proc_info.name.clone(),
                            original_priority: None,
                            applied_priority: None,
                            original_cpu_sets: Some(before.clone()),
                            applied_cpu_sets: Some(verified.cpu_set_ids.clone()),
                            original_efficiency_mode: None,
                            applied_efficiency_mode: None,
                            source: source.to_string(),
                            saved_at_ms: chrono::Utc::now().timestamp_millis(),
                        });
                    if entry.original_cpu_sets.is_none() {
                        entry.original_cpu_sets = Some(before);
                    }
                    entry.applied_cpu_sets = Some(verified.cpu_set_ids.clone());
                    Some(entry.clone())
                };

                Ok((verified, log, saved_snapshot))
            }
            Err(err) => {
                log.success = false;
                log.error_message = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Enables or disables Windows 10/11 EcoQoS Efficiency Mode (`ProcessPowerThrottling`)
    /// with safety validation, OS read-back verification, and rollback snapshot recording.
    pub fn set_efficiency_mode(
        &self,
        pid: u32,
        enabled: bool,
        source: &str,
        actor: &str,
    ) -> Result<(bool, OperationLogEntry, Option<SavedProcessState>)> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::SetPriority,
        )?;

        let before = self
            .platform
            .get_efficiency_mode(proc_info.identity)
            .ok()
            .or(proc_info.efficiency_mode);

        let mut log = OperationLogEntry::new("process", "set_efficiency_mode", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name.clone());
        log.before_value = before.map(|b| if b { "eco_qos_on" } else { "eco_qos_off" }.to_string());

        match self.platform.set_efficiency_mode(proc_info.identity, enabled) {
            Ok(verified) => {
                log.after_value = Some(if verified { "eco_qos_on" } else { "eco_qos_off" }.to_string());
                log.success = true;

                let saved_snapshot = {
                    let mut guard = self.state.write();
                    if let Some(p) = guard.processes.get_mut(&proc_info.identity) {
                        p.efficiency_mode = Some(verified);
                    }
                    let entry = guard
                        .saved_states
                        .entry(proc_info.identity)
                        .or_insert_with(|| SavedProcessState {
                            identity: proc_info.identity,
                            process_name: proc_info.name.clone(),
                            original_priority: None,
                            applied_priority: None,
                            original_cpu_sets: None,
                            applied_cpu_sets: None,
                            original_efficiency_mode: before,
                            applied_efficiency_mode: Some(verified),
                            source: source.to_string(),
                            saved_at_ms: chrono::Utc::now().timestamp_millis(),
                        });
                    if entry.original_efficiency_mode.is_none() {
                        entry.original_efficiency_mode = before;
                    }
                    entry.applied_efficiency_mode = Some(verified);
                    Some(entry.clone())
                };

                Ok((verified, log, saved_snapshot))
            }
            Err(err) => {
                log.success = false;
                log.error_message = Some(err.to_string());
                Err(err)
            }
        }
    }

    /// Restores a process's priority and CPU Sets back to its originally captured state,
    /// only reverting attributes that still match what this software previously applied.
    pub fn restore_original(&self, pid: u32, actor: &str) -> Result<OperationLogEntry> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        let saved = self
            .state
            .read()
            .saved_states
            .get(&proc_info.identity)
            .cloned()
            .ok_or_else(|| {
                OptimizerError::InvalidArgument(format!(
                    "No saved original configuration recorded for PID {pid}"
                ))
            })?;

        let mut restored_parts = Vec::new();

        if let (Some(orig), Some(applied)) = (saved.original_priority, saved.applied_priority)
            && let Ok(current) = self.platform.get_priority(proc_info.identity)
                && current == applied {
                    let verified = self.platform.set_priority(proc_info.identity, orig)?;
                    restored_parts.push(format!("priority->{}", verified.as_str()));
                }

        if let (Some(orig_sets), Some(applied_sets)) =
            (&saved.original_cpu_sets, &saved.applied_cpu_sets)
            && let Ok(current) = self.platform.get_cpu_affinity(proc_info.identity)
                && cpu_sets_equal(&current.cpu_set_ids, applied_sets) {
                    let verified = self.platform.set_cpu_sets(proc_info.identity, orig_sets)?;
                    restored_parts.push(format!("cpu_sets->{:?}", verified.cpu_set_ids));
                }

        if let (Some(orig_eco), Some(applied_eco)) =
            (saved.original_efficiency_mode, saved.applied_efficiency_mode)
            && let Ok(current) = self.platform.get_efficiency_mode(proc_info.identity)
                && current == applied_eco
            {
                let verified = self.platform.set_efficiency_mode(proc_info.identity, orig_eco)?;
                restored_parts.push(format!("eco_qos->{verified}"));
            }

        self.state.write().saved_states.remove(&proc_info.identity);

        let mut log = OperationLogEntry::new("process", "restore_original", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name);
        log.after_value = Some(if restored_parts.is_empty() {
            "no_op (state externally modified)".to_string()
        } else {
            restored_parts.join(", ")
        });
        Ok(log)
    }

    /// Terminates a process after verifying it is not protected or critical.
    pub fn terminate_process(&self, pid: u32, actor: &str) -> Result<OperationLogEntry> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::Terminate,
        )?;

        self.platform.terminate_process(proc_info.identity)?;

        let mut log = OperationLogEntry::new("process", "terminate", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name);
        Ok(log)
    }

    /// Suspends threads of a non-protected process, reporting complete vs partial thread outcomes.
    pub fn suspend_process(&self, pid: u32, actor: &str) -> Result<OperationLogEntry> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::Suspend,
        )?;

        let result = self.platform.suspend_process(proc_info.identity)?;
        if result.complete {
            let mut guard = self.state.write();
            if let Some(p) = guard.processes.get_mut(&proc_info.identity) {
                p.status = ProcessStatus::Suspended;
            }
        }

        let mut log = OperationLogEntry::new("process", "suspend", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name);
        log.success = result.complete;
        log.status = Some(result.status);
        log.after_value = Some(format!(
            "{} (ok={}/{}, failed={}, skipped={})",
            if result.complete {
                "suspended"
            } else {
                "partial_suspend"
            },
            result.succeeded,
            result.total_threads,
            result.failed,
            result.skipped
        ));
        log.error_message = result.error_summary;
        Ok(log)
    }

    /// Resumes suspended threads of a process, distinguishing skipped already-running threads
    /// and partial thread failures.
    pub fn resume_process(&self, pid: u32, actor: &str) -> Result<OperationLogEntry> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;

        validate_process_action(
            proc_info.pid,
            &proc_info.name,
            proc_info.is_critical,
            proc_info.pid == self.self_pid,
            ProcessActionKind::Resume,
        )?;

        let result = self.platform.resume_process(proc_info.identity)?;
        if result.complete {
            let mut guard = self.state.write();
            if let Some(p) = guard.processes.get_mut(&proc_info.identity) {
                p.status = ProcessStatus::Running;
            }
        }

        let mut log = OperationLogEntry::new("process", "resume", actor);
        log.target_pid = Some(proc_info.pid);
        log.target_process = Some(proc_info.name);
        log.success = result.complete;
        log.status = Some(result.status);
        log.after_value = Some(format!(
            "{} (resumed={}/{}, already_running={}, failed={})",
            if result.complete {
                "resumed"
            } else {
                "partial_resume"
            },
            result.succeeded,
            result.total_threads,
            result.skipped,
            result.failed
        ));
        log.error_message = result.error_summary;
        Ok(log)
    }

    /// Opens the executable directory of a tracked process.
    pub fn open_process_folder(&self, pid: u32) -> Result<()> {
        let proc_info = self
            .find_by_pid(pid)
            .ok_or(OptimizerError::ProcessNotFound { pid })?;
        let exe_path = proc_info.exe_path.ok_or_else(|| {
            OptimizerError::AccessDenied {
                target: format!("pid:{pid}"),
                detail: "Executable path unavailable (insufficient permissions)".to_string(),
            }
        })?;
        self.platform.open_process_folder(&exe_path)
    }

    /// Returns a copy of all currently tracked saved states for rollback inspection.
    pub fn saved_states(&self) -> Vec<SavedProcessState> {
        self.state.read().saved_states.values().cloned().collect()
    }
}

fn process_meaningfully_changed(old: &ProcessInfo, new: &ProcessInfo) -> bool {
    (old.cpu_usage_normalized_pct - new.cpu_usage_normalized_pct).abs() >= 0.05
        || old.working_set_bytes != new.working_set_bytes
        || old.private_bytes != new.private_bytes
        || old.thread_count != new.thread_count
        || old.handle_count != new.handle_count
        || old.priority != new.priority
        || old.efficiency_mode != new.efficiency_mode
        || old.cpu_sets != new.cpu_sets
        || old.status != new.status
        || old.managed_by_rule != new.managed_by_rule
        || old.throttled_by_scheduler != new.throttled_by_scheduler
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{OperationStatus, RawProcessSample, ThreadOperationResult};
    use parking_lot::Mutex;

    struct MockPlatform {
        priorities: Mutex<HashMap<u32, PriorityClass>>,
    }

    impl MockPlatform {
        fn new() -> Self {
            let mut map = HashMap::new();
            map.insert(5000, PriorityClass::Normal);
            map.insert(600, PriorityClass::High);
            Self {
                priorities: Mutex::new(map),
            }
        }
    }

    impl ProcessPlatform for MockPlatform {
        fn enumerate_processes(&self) -> Result<Vec<RawProcessSample>> {
            let prios = self.priorities.lock();
            Ok(vec![
                RawProcessSample {
                    identity: ProcessIdentity::new(5000, 12345),
                    parent_pid: 100,
                    name: "worker.exe".into(),
                    exe_path: Some("C:\\Apps\\worker.exe".into()),
                    start_time_unix_ms: Some(1_700_000_000_000),
                    kernel_time_100ns: 1000,
                    user_time_100ns: 2000,
                    working_set_bytes: 50_000_000,
                    peak_working_set_bytes: 60_000_000,
                    private_bytes: 40_000_000,
                    pagefile_usage_bytes: 40_000_000,
                    thread_count: 4,
                    handle_count: 100,
                    priority: prios.get(&5000).copied(),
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
                },
                RawProcessSample {
                    identity: ProcessIdentity::new(600, 99999),
                    parent_pid: 4,
                    name: "lsass.exe".into(),
                    exe_path: Some("C:\\Windows\\System32\\lsass.exe".into()),
                    start_time_unix_ms: Some(1_700_000_000_000),
                    kernel_time_100ns: 0,
                    user_time_100ns: 0,
                    working_set_bytes: 20_000_000,
                    peak_working_set_bytes: 25_000_000,
                    private_bytes: 15_000_000,
                    pagefile_usage_bytes: 15_000_000,
                    thread_count: 12,
                    handle_count: 900,
                    priority: prios.get(&600).copied(),
                    efficiency_mode: None,
                    cpu_sets: vec![],
                    affinity_mask: None,
                    username: Some("NT AUTHORITY\\SYSTEM".into()),
                    user_sid: Some("S-1-5-18".into()),
                    session_id: Some(0),
                    is_elevated: Some(true),
                    is_critical: true,
                    access_limited: false,
                    status: ProcessStatus::Running,
                },
            ])
        }

        fn get_priority(&self, identity: ProcessIdentity) -> Result<PriorityClass> {
            self.priorities
                .lock()
                .get(&identity.pid)
                .copied()
                .ok_or(OptimizerError::ProcessNotFound { pid: identity.pid })
        }

        fn set_priority(
            &self,
            identity: ProcessIdentity,
            priority: PriorityClass,
        ) -> Result<PriorityClass> {
            self.priorities.lock().insert(identity.pid, priority);
            Ok(priority)
        }

        fn get_cpu_affinity(&self, _identity: ProcessIdentity) -> Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: vec![],
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: CpuAffinityMode::Unrestricted,
                fallback_reason: None,
            })
        }

        fn set_cpu_sets(
            &self,
            _identity: ProcessIdentity,
            cpu_set_ids: &[u32],
        ) -> Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: cpu_set_ids.to_vec(),
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: CpuAffinityMode::CpuSets,
                fallback_reason: None,
            })
        }

        fn terminate_process(&self, _identity: ProcessIdentity) -> Result<()> {
            Ok(())
        }
        fn suspend_process(&self, _identity: ProcessIdentity) -> Result<ThreadOperationResult> {
            Ok(ThreadOperationResult {
                total_threads: 4,
                succeeded: 3,
                failed: 1,
                skipped: 0,
                complete: false,
                status: OperationStatus::PartialSuccess,
                error_summary: Some("1/4 threads failed".into()),
            })
        }
        fn resume_process(&self, _identity: ProcessIdentity) -> Result<ThreadOperationResult> {
            Ok(ThreadOperationResult {
                total_threads: 4,
                succeeded: 3,
                failed: 0,
                skipped: 1,
                complete: true,
                status: OperationStatus::Success,
                error_summary: None,
            })
        }
        fn open_process_folder(&self, _exe_path: &str) -> Result<()> {
            Ok(())
        }
        fn get_foreground_pid(&self) -> Option<u32> {
            None
        }
        fn is_current_process_elevated(&self) -> bool {
            false
        }
    }

    #[test]
    fn enforces_protection_realtime_confirmation_and_rollback() {
        let plat = Arc::new(MockPlatform::new());
        let mgr = ProcessManager::new(Arc::clone(&plat), 8);
        let delta = mgr.refresh().expect("refresh");
        assert!(delta.full_sync);
        assert_eq!(delta.total_count, 2);

        // Protected process blocked
        assert!(mgr.terminate_process(600, "user").is_err());

        // RealTime blocked without confirmation
        assert!(mgr
            .set_priority(5000, PriorityClass::RealTime, false, "manual", "user")
            .is_err());

        // Valid change & rollback
        let (verified, _log, saved) = mgr
            .set_priority(5000, PriorityClass::BelowNormal, false, "manual", "user")
            .expect("set BelowNormal");
        assert_eq!(verified, PriorityClass::BelowNormal);
        assert!(saved.is_some());

        let restore_log = mgr.restore_original(5000, "user").expect("restore");
        assert!(restore_log.success);
        assert_eq!(
            plat.get_priority(ProcessIdentity::new(5000, 12345)).unwrap(),
            PriorityClass::Normal
        );

        // Partial thread suspension must report PartialSuccess (never silent success)
        let susp = mgr.suspend_process(5000, "user").expect("suspend");
        assert!(!susp.success);
        assert_eq!(susp.status, Some(OperationStatus::PartialSuccess));
        assert!(susp.error_message.is_some());

        // Full resume reports Success and distinguishes skipped already-running threads
        let resm = mgr.resume_process(5000, "user").expect("resume");
        assert!(resm.success);
        assert_eq!(resm.status, Some(OperationStatus::Success));
        assert!(resm
            .after_value
            .as_deref()
            .unwrap_or("")
            .contains("already_running=1"));
    }
}
