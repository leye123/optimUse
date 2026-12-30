//! Performance Mode controller (Normal, Performance, Game, Power, Custom)
//! with verified state persistence and automatic Game Mode entry/exit rollback.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use optimizer_common::{OptimizerError, Result};
use optimizer_core::{
    OperationLogEntry, PerformanceModeKind, PerformanceProfile, PowerPlatform, PriorityClass,
    ProcessIdentity, ProcessInfo, ProcessPlatform, SavedProcessState,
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
            }),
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

        let live_names: HashSet<String> = processes
            .iter()
            .map(|p| p.name.to_ascii_lowercase())
            .collect();

        let (active_id, prev_id, profiles) = {
            let g = self.state.lock();
            (
                g.active_profile_id.clone(),
                g.previous_profile_id.clone(),
                g.profiles.clone(),
            )
        };

        // 1. If currently in an auto-activated mode (like Game Mode), check if all target processes exited.
        if let Some(restore_mode_id) = prev_id {
            if let Some(active_profile) = profiles.iter().find(|p| p.id == active_id) {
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
            if needs_switch {
                if let Ok(prev_guid) = power_platform.get_active_power_plan() {
                    if !prev_guid.eq_ignore_ascii_case(target_guid) {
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
            if self
                .state
                .lock()
                .applied_processes
                .contains_key(&proc_info.identity)
            {
                continue;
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

            if target_set.contains(&lower) {
                if let Some(target_prio) = profile.target_priority {
                    if !target_prio.is_dangerous() && proc_info.priority != Some(target_prio) {
                        if let Ok((verified, log, saved)) = process_mgr.set_priority(
                            proc_info.pid,
                            target_prio,
                            false,
                            &source_tag,
                            actor,
                        ) {
                            record.original_priority = proc_info.priority;
                            record.applied_priority = Some(verified);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                    }
                }
                if let Some(cpu_sets) = &profile.target_cpu_sets {
                    if !cpu_sets.is_empty() && proc_info.cpu_sets != *cpu_sets {
                        if let Ok((verified, log, saved)) =
                            process_mgr.set_cpu_sets(proc_info.pid, cpu_sets, &source_tag, actor)
                        {
                            record.original_cpu_sets = Some(proc_info.cpu_sets.clone());
                            record.applied_cpu_sets = Some(verified.cpu_set_ids);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                    }
                }
            } else if bg_set.contains(&lower) {
                // Conservative background load management while Performance / Game mode is active.
                if let Some(curr) = proc_info.priority {
                    if let Some(stepped) = curr.conservative_throttle_target() {
                        if let Ok((verified, log, saved)) = process_mgr.set_priority(
                            proc_info.pid,
                            stepped,
                            false,
                            &source_tag,
                            actor,
                        ) {
                            record.original_priority = Some(curr);
                            record.applied_priority = Some(verified);
                            logs.push(log);
                            if let Some(s) = saved {
                                saved_states.push(s);
                            }
                            modified = true;
                        }
                    }
                }
            }

            if modified {
                self.state
                    .lock()
                    .applied_processes
                    .insert(proc_info.identity, record);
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
            if let (Some(orig), Some(applied)) = (item.original_priority, item.applied_priority) {
                if let Ok(curr) = platform.get_priority(item.identity) {
                    if curr == applied {
                        if let Ok(v) = platform.set_priority(item.identity, orig) {
                            restored.push(format!("priority->{}", v.as_str()));
                        }
                    }
                }
            }
            if let (Some(orig_sets), Some(applied_sets)) =
                (&item.original_cpu_sets, &item.applied_cpu_sets)
            {
                if let Ok(curr) = platform.get_cpu_affinity(item.identity) {
                    if curr.cpu_set_ids == *applied_sets {
                        if let Ok(v) = platform.set_cpu_sets(item.identity, orig_sets) {
                            restored.push(format!("cpu_sets->{:?}", v.cpu_set_ids));
                        }
                    }
                }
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
