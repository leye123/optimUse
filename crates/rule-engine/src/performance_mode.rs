//! Performance Mode controller (Normal, Performance, Game, Power, Custom)
//! with verified state persistence and automatic Game Mode entry/exit rollback.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{
    cpu_sets_equal, ModeRollbackSnapshot, OperationLogEntry, OperationStatus, PerformanceModeKind,
    PerformanceProfile, PowerPlatform, PriorityClass, ProcessIdentity, ProcessInfo,
    ProcessPlatform, SavedProcessState,
};
use optimizer_process::ProcessManager;
use parking_lot::Mutex;

#[derive(Debug, Clone)]
struct ModeAppliedProcess {
    identity: ProcessIdentity,
    process_name: String,
    original_priority: Option<PriorityClass>,
    applied_priority: Option<PriorityClass>,
    original_cpu_sets: Option<Vec<u32>>,
    applied_cpu_sets: Option<Vec<u32>>,
}

struct ModeState {
    profiles: Vec<PerformanceProfile>,
    active_profile_id: String,
    /// When auto-activated (e.g. Game Mode triggered by game launch), remembers prior mode to restore.
    previous_profile_id: Option<String>,
    /// Previous Windows power plan GUID saved before switching.
    previous_power_plan_guid: Option<String>,
    /// Processes modified by the currently active mode (for confirmed restoration on exit).
    applied_processes: HashMap<ProcessIdentity, ModeAppliedProcess>,
    /// Processes whose mode application failed (e.g. anti-cheat / AccessDenied); audited once per instance.
    failed_processes: HashSet<ProcessIdentity>,
}

/// Coordinates Normal / Performance / Game / Power / Custom mode transitions and safe rollbacks.
pub struct PerformanceModeController {
    state: Mutex<ModeState>,
}

impl Default for PerformanceModeController {
    fn default() -> Self {
        Self::new(PerformanceProfile::default_builtins(), "normal".to_string())
    }
}

impl PerformanceModeController {
    pub fn new(profiles: Vec<PerformanceProfile>, active_profile_id: String) -> Self {
        let profiles = if profiles.is_empty() {
            PerformanceProfile::default_builtins()
        } else {
            profiles
        };
        Self {
            state: Mutex::new(ModeState {
                profiles,
                active_profile_id,
                previous_profile_id: None,
                previous_power_plan_guid: None,
                applied_processes: HashMap::new(),
                failed_processes: HashSet::new(),
            }),
        }
    }

    /// Rehydrates persisted rollback metadata (prior power plan & prior auto-mode) after a service restart.
    pub fn restore_persisted_rollback(&self, snapshot: ModeRollbackSnapshot) {
        let mut g = self.state.lock();
        if g.profiles.iter().any(|p| p.id == snapshot.active_profile_id) {
            g.active_profile_id = snapshot.active_profile_id;
        }
        g.previous_profile_id = snapshot.previous_profile_id;
        g.previous_power_plan_guid = snapshot.previous_power_plan_guid;
    }

    /// Returns a snapshot of rollback state that must survive service restart, or `None` when clean.
    pub fn rollback_snapshot(&self) -> Option<ModeRollbackSnapshot> {
        let g = self.state.lock();
        if g.previous_profile_id.is_some() || g.previous_power_plan_guid.is_some() {
            Some(ModeRollbackSnapshot {
                active_profile_id: g.active_profile_id.clone(),
                previous_profile_id: g.previous_profile_id.clone(),
                previous_power_plan_guid: g.previous_power_plan_guid.clone(),
            })
        } else {
            None
        }
    }

    pub fn list_profiles(&self) -> Vec<PerformanceProfile> {
        self.state.lock().profiles.clone()
    }

    pub fn active_mode_id(&self) -> String {
        self.state.lock().active_profile_id.clone()
    }

    pub fn set_profiles(&self, profiles: Vec<PerformanceProfile>) {
        self.state.lock().profiles = profiles;
    }

    /// Manually activates a performance profile, rolling back prior mode overrides safely.
    pub fn activate_mode<P: ProcessPlatform, W: PowerPlatform>(
        &self,
        profile_id: &str,
        processes: &[ProcessInfo],
        platform: &Arc<P>,
        power_platform: &Arc<W>,
        process_mgr: &ProcessManager<P>,
        actor: &str,
    ) -> Result<(Vec<OperationLogEntry>, Vec<SavedProcessState>)> {
        let target_profile = self
            .state
            .lock()
            .profiles
            .iter()
            .find(|p| p.id == profile_id)
            .cloned()
            .ok_or_else(|| {
                OptimizerError::InvalidArgument(format!("Unknown performance profile '{profile_id}'"))
            })?;

        let mut logs = self.rollback_current_mode(platform, power_platform, actor);

        {
            let mut g = self.state.lock();
            g.active_profile_id = target_profile.id.clone();
            g.previous_profile_id = None;
        }

        let (apply_logs, saved) = self.apply_profile(
            &target_profile,
            processes,
            power_platform,
            process_mgr,
            actor,
        );
        logs.extend(apply_logs);

        let mut switch_log = OperationLogEntry::new("performance_mode", "switch_mode", actor);
        switch_log.after_value = Some(target_profile.name);
        logs.push(switch_log);

        Ok((logs, saved))
    }

    /// Periodic tick supporting automatic Game Mode activation on game launch and
    /// clean state restoration after game exit (Section 5).
    pub fn tick<P: ProcessPlatform, W: PowerPlatform>(
        &self,
        processes: &[ProcessInfo],
        platform: &Arc<P>,
        power_platform: &Arc<W>,
        process_mgr: &ProcessManager<P>,
    ) -> (Vec<OperationLogEntry>, Vec<SavedProcessState>) {
        let mut logs = Vec::new();
        let mut saved_states = Vec::new();

        let live_ids: HashSet<ProcessIdentity> = processes.iter().map(|p| p.identity).collect();
        let live_names: HashSet<String> = processes
            .iter()
            .map(|p| p.name.to_ascii_lowercase())
            .collect();

        // Prune exited processes from tracking maps every tick so long-lived non-Normal modes
        // never leak memory for short-lived matching processes.
        {
            let mut g = self.state.lock();
            g.applied_processes.retain(|id, _| live_ids.contains(id));
            g.failed_processes.retain(|id| live_ids.contains(id));
        }

        let (active_id, prev_id, profiles) = {
            let g = self.state.lock();
            (
                g.active_profile_id.clone(),
                g.previous_profile_id.clone(),
                g.profiles.clone(),
            )
        };

        // 1. If currently in an auto-activated mode (like Game Mode), check if all target processes exited.
        if let Some(restore_mode_id) = prev_id
            && let Some(active_profile) = profiles.iter().find(|p| p.id == active_id) {
                let any_target_running = active_profile
                    .target_processes
                    .iter()
                    .any(|t| live_names.contains(&t.trim().to_ascii_lowercase()));

                if !any_target_running {
                    if active_profile.restore_on_exit {
                        logs.extend(self.rollback_current_mode(
                            platform,
                            power_platform,
                            "performance_mode",
                        ));
                    }
                    let mut g = self.state.lock();
                    g.active_profile_id = restore_mode_id.clone();
                    g.previous_profile_id = None;
                    drop(g);

                    let mut exit_log = OperationLogEntry::new(
                        "performance_mode",
                        "auto_exit_mode",
                        "performance_mode",
                    );
                    exit_log.before_value = Some(active_profile.name.clone());
                    exit_log.after_value = Some(restore_mode_id);
                    logs.push(exit_log);
                    return (logs, saved_states);
                }
            }

        // 2. If in Normal mode, check if any auto-activate profile (e.g. Game Mode) matched a live process.
        if active_id == "normal" {
            for profile in &profiles {
                if !profile.enabled
                    || !profile.auto_activate_on_process
                    || profile.target_processes.is_empty()
                {
                    continue;
                }
                let matched = profile
                    .target_processes
                    .iter()
                    .any(|t| live_names.contains(&t.trim().to_ascii_lowercase()));
                if matched {
                    {
                        let mut g = self.state.lock();
                        g.previous_profile_id = Some(g.active_profile_id.clone());
                        g.active_profile_id = profile.id.clone();
                    }
                    let (apply_logs, saved) = self.apply_profile(
                        profile,
                        processes,
                        power_platform,
                        process_mgr,
                        "performance_mode",
                    );
                    logs.extend(apply_logs);
                    saved_states.extend(saved);

                    let mut enter_log = OperationLogEntry::new(
                        "performance_mode",
                        "auto_enter_mode",
                        "performance_mode",
                    );
                    enter_log.after_value = Some(profile.name.clone());
                    logs.push(enter_log);
                    break;
                }
            }
        } else if let Some(active_profile) = profiles.iter().find(|p| p.id == active_id) {
            // 3. Keep applying active non-normal profile to newly launched matching processes.
            if active_profile.kind != PerformanceModeKind::Normal {
                let (apply_logs, saved) = self.apply_profile(
                    active_profile,
                    processes,
                    power_platform,
                    process_mgr,
                    "performance_mode",
                );
                logs.extend(apply_logs);
                saved_states.extend(saved);
            }
        }

        (logs, saved_states)
    }

    fn apply_profile<P: ProcessPlatform, W: PowerPlatform>(
        &self,
        profile: &PerformanceProfile,
        processes: &[ProcessInfo],
        power_platform: &Arc<W>,
        process_mgr: &ProcessManager<P>,
        actor: &str,
    ) -> (Vec<OperationLogEntry>, Vec<SavedProcessState>) {
        let mut logs = Vec::new();
        let mut saved_states = Vec::new();

        // Switch Windows Power Plan if configured and not yet saved for this mode.
        if let Some(target_guid) = profile
            .power_plan_guid
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let needs_switch = self.state.lock().previous_power_plan_guid.is_none();
            if needs_switch
                && let Ok(prev_guid) = power_platform.get_active_power_plan()
                    && !prev_guid.eq_ignore_ascii_case(target_guid) {
                        let mut log = OperationLogEntry::new(
                            "performance_mode",
                            "set_power_plan",
                            actor,
                        );
                        log.before_value = Some(prev_guid.clone());
                        match power_platform.set_active_power_plan(target_guid) {
                            Ok(active) => {
                                log.after_value = Some(active);
                                self.state.lock().previous_power_plan_guid = Some(prev_guid);
                            }
                            Err(e) => {
                                log.success = false;
                                log.error_message = Some(e.to_string());
                            }
                        }
                        logs.push(log);
                    }
        }

        let target_set: HashSet<String> = profile
            .target_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let bg_set: HashSet<String> = profile
            .background_throttle_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let source_tag = format!("mode:{}", profile.id);

        for proc_info in processes {
            if proc_info.is_protected || proc_info.is_critical {
                continue;
            }
            {
                let g = self.state.lock();
                if g.applied_processes.contains_key(&proc_info.identity)
                    || g.failed_processes.contains(&proc_info.identity)
                {
                    continue;
                }
            }

            let lower = proc_info.name.to_ascii_lowercase();
            let mut record = ModeAppliedProcess {
                identity: proc_info.identity,
                process_name: proc_info.name.clone(),
                original_priority: None,
                applied_priority: None,
                original_cpu_sets: None,
                applied_cpu_sets: None,
            };
            let mut modified = false;
            let mut had_error = false;

            if target_set.contains(&lower) {
                if let Some(target_prio) = profile.target_priority
                    && !target_prio.is_dangerous() && proc_info.priority != Some(target_prio)
                {
                    match process_mgr.set_priority(
                        proc_info.pid,
                        target_prio,
                        false,
                        &source_tag,
                        actor,
                    ) {
                        Ok((verified, log, saved)) => {
                            record.original_priority = proc_info.priority;
                            record.applied_priority = Some(verified);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                        Err(err) => {
                            had_error = true;
                            logs.push(build_mode_error_log(
                                "mode_set_priority",
                                actor,
                                proc_info,
                                &err,
                            ));
                        }
                    }
                }
                if let Some(cpu_sets) = &profile.target_cpu_sets
                    && !cpu_sets.is_empty() && !cpu_sets_equal(&proc_info.cpu_sets, cpu_sets)
                {
                    match process_mgr.set_cpu_sets(proc_info.pid, cpu_sets, &source_tag, actor) {
                        Ok((verified, log, saved)) => {
                            record.original_cpu_sets = Some(proc_info.cpu_sets.clone());
                            record.applied_cpu_sets = Some(verified.cpu_set_ids);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                        Err(err) => {
                            had_error = true;
                            logs.push(build_mode_error_log(
                                "mode_set_cpu_sets",
                                actor,
                                proc_info,
                                &err,
                            ));
                        }
                    }
                }
            } else if bg_set.contains(&lower) {
                // Conservative background load management while Performance / Game mode is active.
                if let Some(curr) = proc_info.priority
                    && let Some(stepped) = curr.conservative_throttle_target()
                {
                    match process_mgr.set_priority(
                        proc_info.pid,
                        stepped,
                        false,
                        &source_tag,
                        actor,
                    ) {
                        Ok((verified, log, saved)) => {
                            record.original_priority = Some(curr);
                            record.applied_priority = Some(verified);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                        Err(err) => {
                            had_error = true;
                            logs.push(build_mode_error_log(
                                "mode_throttle_background",
                                actor,
                                proc_info,
                                &err,
                            ));
                        }
                    }
                }
            }

            if modified {
                self.state
                    .lock()
                    .applied_processes
                    .insert(proc_info.identity, record);
            } else if had_error {
                self.state.lock().failed_processes.insert(proc_info.identity);
            }
        }

        (logs, saved_states)
    }

    fn rollback_current_mode<P: ProcessPlatform, W: PowerPlatform>(
        &self,
        platform: &Arc<P>,
        power_platform: &Arc<W>,
        actor: &str,
    ) -> Vec<OperationLogEntry> {
        let (prev_power, applied_list): (Option<String>, Vec<ModeAppliedProcess>) = {
            let mut g = self.state.lock();
            g.failed_processes.clear();
            (
                g.previous_power_plan_guid.take(),
                g.applied_processes.drain().map(|(_, v)| v).collect(),
            )
        };

        let mut logs = Vec::new();

        if let Some(guid) = prev_power {
            let mut log = OperationLogEntry::new("performance_mode", "restore_power_plan", actor);
            log.after_value = Some(guid.clone());
            if let Err(e) = power_platform.set_active_power_plan(&guid) {
                log.success = false;
                log.error_message = Some(e.to_string());
            }
            logs.push(log);
        }

        for item in applied_list {
            let mut restored = Vec::new();
            if let (Some(orig), Some(applied)) = (item.original_priority, item.applied_priority)
                && let Ok(curr) = platform.get_priority(item.identity)
                    && curr == applied
                        && let Ok(v) = platform.set_priority(item.identity, orig) {
                            restored.push(format!("priority->{}", v.as_str()));
                        }
            if let (Some(orig_sets), Some(applied_sets)) =
                (&item.original_cpu_sets, &item.applied_cpu_sets)
                && let Ok(curr) = platform.get_cpu_affinity(item.identity)
                    && cpu_sets_equal(&curr.cpu_set_ids, applied_sets)
                        && let Ok(v) = platform.set_cpu_sets(item.identity, orig_sets) {
                            restored.push(format!("cpu_sets->{:?}", v.cpu_set_ids));
                        }
            if !restored.is_empty() {
                let mut log =
                    OperationLogEntry::new("performance_mode", "restore_process_state", actor);
                log.target_pid = Some(item.identity.pid);
                log.target_process = Some(item.process_name);
                log.after_value = Some(restored.join(", "));
                logs.push(log);
            }
        }

        logs
    }
}

fn build_mode_error_log(
    action: &str,
    actor: &str,
    proc_info: &ProcessInfo,
    err: &OptimizerError,
) -> OperationLogEntry {
    let mut log = OperationLogEntry::new("performance_mode", action, actor);
    log.target_pid = Some(proc_info.pid);
    log.target_process = Some(proc_info.name.clone());
    log.success = false;
    log.status = Some(match err {
        OptimizerError::AccessDenied { .. } | OptimizerError::ProtectedProcess { .. } => {
            OperationStatus::AccessDenied
        }
        OptimizerError::ProcessNotFound { .. } => OperationStatus::ProcessExited,
        OptimizerError::UnsupportedOperation { .. } => OperationStatus::Unsupported,
        _ => OperationStatus::Failed,
    });
    log.error_message = Some(err.to_string());
    log
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{
        CpuAffinityInfo, CpuAffinityMode, PowerPlanInfo, ProcessStatus, RawProcessSample,
        ThreadOperationResult,
    };

    struct MockGamePlatform {
        active_plan: Mutex<String>,
        deny_priority: bool,
        game_running: Mutex<bool>,
    }

    impl MockGamePlatform {
        fn new(deny_priority: bool) -> Self {
            Self {
                active_plan: Mutex::new("balanced-guid".into()),
                deny_priority,
                game_running: Mutex::new(true),
            }
        }
    }

    impl ProcessPlatform for MockGamePlatform {
        fn enumerate_processes(&self) -> Result<Vec<RawProcessSample>> {
            if !*self.game_running.lock() {
                return Ok(Vec::new());
            }
            Ok(vec![RawProcessSample {
                identity: ProcessIdentity::new(4242, 77777),
                parent_pid: 1,
                name: "mygame.exe".into(),
                exe_path: Some("C:\\Games\\mygame.exe".into()),
                start_time_unix_ms: Some(1_700_000_000_000),
                kernel_time_100ns: 100,
                user_time_100ns: 100,
                working_set_bytes: 500_000_000,
                peak_working_set_bytes: 500_000_000,
                private_bytes: 400_000_000,
                pagefile_usage_bytes: 400_000_000,
                thread_count: 8,
                handle_count: 200,
                priority: Some(PriorityClass::Normal),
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
        fn get_priority(&self, _id: ProcessIdentity) -> Result<PriorityClass> {
            Ok(PriorityClass::Normal)
        }
        fn set_priority(&self, _id: ProcessIdentity, p: PriorityClass) -> Result<PriorityClass> {
            if self.deny_priority {
                return Err(OptimizerError::AccessDenied {
                    target: "mygame.exe".into(),
                    detail: "Anti-cheat protected process".into(),
                });
            }
            Ok(p)
        }
        fn get_cpu_affinity(&self, _id: ProcessIdentity) -> Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: vec![],
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: CpuAffinityMode::Unrestricted,
                fallback_reason: None,
            })
        }
        fn set_cpu_sets(&self, _id: ProcessIdentity, ids: &[u32]) -> Result<CpuAffinityInfo> {
            Ok(CpuAffinityInfo {
                cpu_set_ids: ids.to_vec(),
                legacy_mask: Some(0xFF),
                system_mask: Some(0xFF),
                uses_cpu_sets: true,
                mode: CpuAffinityMode::CpuSets,
                fallback_reason: None,
            })
        }
        fn terminate_process(&self, _id: ProcessIdentity) -> Result<()> {
            Ok(())
        }
        fn suspend_process(&self, _id: ProcessIdentity) -> Result<ThreadOperationResult> {
            unreachable!()
        }
        fn resume_process(&self, _id: ProcessIdentity) -> Result<ThreadOperationResult> {
            unreachable!()
        }
        fn open_process_folder(&self, _exe: &str) -> Result<()> {
            Ok(())
        }
        fn get_foreground_pid(&self) -> Option<u32> {
            None
        }
        fn is_current_process_elevated(&self) -> bool {
            true
        }
    }

    impl PowerPlatform for MockGamePlatform {
        fn list_power_plans(&self) -> Result<Vec<PowerPlanInfo>> {
            Ok(Vec::new())
        }
        fn get_active_power_plan(&self) -> Result<String> {
            Ok(self.active_plan.lock().clone())
        }
        fn set_active_power_plan(&self, guid: &str) -> Result<String> {
            *self.active_plan.lock() = guid.to_string();
            Ok(guid.to_string())
        }
    }

    #[test]
    fn logs_access_denied_once_and_restores_power_plan_across_simulated_restart() {
        let plat = Arc::new(MockGamePlatform::new(true));
        let proc_mgr = ProcessManager::new(Arc::clone(&plat), 8);
        let _ = proc_mgr.refresh();
        let procs = proc_mgr.list_processes();

        let mut profiles = PerformanceProfile::default_builtins();
        let game = profiles.iter_mut().find(|p| p.id == "game").unwrap();
        game.target_processes = vec!["mygame.exe".into()];
        game.power_plan_guid = Some("high-perf-guid".into());

        let ctrl1 = PerformanceModeController::new(profiles.clone(), "normal".into());
        let (logs1, _) = ctrl1.tick(&procs, &plat, &plat, &proc_mgr);
        assert_eq!(ctrl1.active_mode_id(), "game");
        assert_eq!(plat.get_active_power_plan().unwrap(), "high-perf-guid");
        // Must audit AccessDenied rather than silently swallowing it!
        assert!(logs1.iter().any(|l| !l.success && l.status == Some(OperationStatus::AccessDenied)));

        // Second tick while same protected process still runs must NOT spam error logs
        let (logs2, _) = ctrl1.tick(&procs, &plat, &plat, &proc_mgr);
        assert!(logs2.is_empty());

        // Persist rollback state and simulate service crash/restart with a fresh controller
        let persisted = ctrl1.rollback_snapshot().expect("rollback snapshot persisted");
        assert_eq!(persisted.previous_power_plan_guid.as_deref(), Some("balanced-guid"));

        let ctrl2 = PerformanceModeController::new(profiles, "normal".into());
        ctrl2.restore_persisted_rollback(persisted);
        assert_eq!(ctrl2.active_mode_id(), "game");

        // Now game exits -> restarted controller cleanly restores original Windows power plan!
        *plat.game_running.lock() = false;
        let (exit_logs, _) = ctrl2.tick(&[], &plat, &plat, &proc_mgr);
        assert_eq!(ctrl2.active_mode_id(), "normal");
        assert_eq!(plat.get_active_power_plan().unwrap(), "balanced-guid");
        assert!(ctrl2.rollback_snapshot().is_none());
        assert!(exit_logs.iter().any(|l| l.action == "restore_power_plan" && l.success));
    }
}
