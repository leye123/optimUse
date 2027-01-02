//! Hysteresis + duration + cooldown automatic working set cleaning policy.
//!
//! Safety guarantees:
//! - Disabled by default (`settings.enabled == false`).
//! - Defaults to `AutoMemoryCleanScope::AllUserProcesses` (trimming eligible non-protected,
//!   non-excluded interactive user processes above `min_working_set_mb`), with an optional
//!   `AllowlistOnly` mode for strict explicit process filtering.
//! - Never cleans protected, critical, Session 0 service, excluded, or self processes.
//! - Requires sustained pressure duration and hysteresis release to prevent thrashing.

use std::collections::{HashMap, HashSet};

use optimizer_common::{AutoMemoryCleanScope, AutoMemoryCleanSettings};
use optimizer_core::{ProcessIdentity, ProcessInfo, SystemMemoryInfo};

/// Stateful policy engine deciding which allowlisted processes are eligible for automatic trimming.
/// Uses strictly monotonic milliseconds (`u64`) for pressure duration, interval, and cooldown checks.
#[derive(Debug, Default)]
pub struct AutoMemoryCleaner {
    high_pressure_since_mono_ms: Option<u64>,
    in_pressure_state: bool,
    last_cycle_mono_ms: Option<u64>,
    per_process_last_clean_mono_ms: HashMap<ProcessIdentity, u64>,
}

impl AutoMemoryCleaner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates current system memory pressure using monotonic `mono_ms` and returns eligible targets.
    pub fn evaluate_targets(
        &mut self,
        mono_ms: u64,
        sys_mem: &SystemMemoryInfo,
        processes: &[ProcessInfo],
        settings: &AutoMemoryCleanSettings,
        self_pid: u32,
    ) -> Vec<ProcessInfo> {
        // Prune exited processes from cooldown tracker.
        let live_ids: HashSet<ProcessIdentity> = processes.iter().map(|p| p.identity).collect();
        self.per_process_last_clean_mono_ms
            .retain(|id, _| live_ids.contains(id));

        let allowlist_empty_in_allowlist_mode = settings.clean_scope
            == AutoMemoryCleanScope::AllowlistOnly
            && settings.allowed_processes.is_empty();

        if !settings.enabled || allowlist_empty_in_allowlist_mode {
            self.high_pressure_since_mono_ms = None;
            self.in_pressure_state = false;
            return Vec::new();
        }

        let avail_mb = sys_mem.available_physical_bytes / (1024 * 1024);
        let exceeds_trigger = sys_mem.memory_load_pct >= settings.memory_threshold_pct
            || (settings.min_available_mb > 0 && avail_mb <= settings.min_available_mb);
        let below_hysteresis = sys_mem.memory_load_pct
            <= (settings.memory_threshold_pct - settings.hysteresis_pct)
            && (settings.min_available_mb == 0 || avail_mb >= settings.min_available_mb + 256);

        let duration_ms = settings.duration_secs.saturating_mul(1000);

        if !self.in_pressure_state {
            if exceeds_trigger {
                let since = *self.high_pressure_since_mono_ms.get_or_insert(mono_ms);
                if mono_ms.saturating_sub(since) >= duration_ms {
                    self.in_pressure_state = true;
                } else {
                    return Vec::new();
                }
            } else {
                self.high_pressure_since_mono_ms = None;
                return Vec::new();
            }
        } else if below_hysteresis {
            self.in_pressure_state = false;
            self.high_pressure_since_mono_ms = None;
            return Vec::new();
        }

        // Enforce global cycle interval.
        let interval_ms = settings.interval_secs.saturating_mul(1000);
        if let Some(last) = self.last_cycle_mono_ms
            && mono_ms.saturating_sub(last) < interval_ms {
                return Vec::new();
            }

        let allowed: HashSet<String> = settings
            .allowed_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let excluded: HashSet<String> = settings
            .excluded_processes
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        let cooldown_ms = settings.cooldown_secs.saturating_mul(1000);
        let min_ws_bytes = settings.min_working_set_mb.max(1).saturating_mul(1024 * 1024);
        let mut targets = Vec::new();

        for proc_info in processes {
            if proc_info.is_protected
                || proc_info.is_critical
                || proc_info.pid == self_pid
                || proc_info.pid == 0
                || proc_info.pid == 4
            {
                continue;
            }

            let lower_name = proc_info.name.to_ascii_lowercase();
            if excluded.contains(&lower_name) {
                continue;
            }

            match settings.clean_scope {
                AutoMemoryCleanScope::AllUserProcesses => {
                    // Never automatically bulk-clean Session 0 Windows services.
                    if proc_info.session_id == Some(0) {
                        continue;
                    }
                }
                AutoMemoryCleanScope::AllowlistOnly => {
                    if !allowed.contains(&lower_name) {
                        continue;
                    }
                }
            }

            if let Some(&last_clean) = self.per_process_last_clean_mono_ms.get(&proc_info.identity)
                && mono_ms.saturating_sub(last_clean) < cooldown_ms
            {
                continue;
            }

            // Skip processes below the configured minimum working set threshold to avoid pointless page faults.
            if proc_info.working_set_bytes < min_ws_bytes {
                continue;
            }

            targets.push(proc_info.clone());
        }

        if !targets.is_empty() {
            self.last_cycle_mono_ms = Some(mono_ms);
            for t in &targets {
                self.per_process_last_clean_mono_ms.insert(t.identity, mono_ms);
            }
        }

        targets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use optimizer_core::{PriorityClass, ProcessStatus};

    fn mk_mem(load_pct: f32, avail_mb: u64) -> SystemMemoryInfo {
        let total = 16 * 1024 * 1024 * 1024u64;
        let avail = avail_mb * 1024 * 1024;
        SystemMemoryInfo {
            total_physical_bytes: total,
            used_physical_bytes: total.saturating_sub(avail),
            available_physical_bytes: avail,
            memory_load_pct: load_pct,
            commit_total_bytes: 0,
            commit_limit_bytes: 0,
            commit_peak_bytes: 0,
            pagefile_total_bytes: 0,
            pagefile_available_bytes: 0,
            pagefile_used_bytes: 0,
            system_cache_bytes: 0,
            kernel_total_bytes: 0,
            kernel_paged_bytes: 0,
            kernel_nonpaged_bytes: 0,
            page_size_bytes: 4096,
            standby_bytes: None,
            standby_core_bytes: None,
            standby_normal_bytes: None,
            standby_reserve_bytes: None,
            modified_page_list_bytes: None,
            free_and_zero_bytes: None,
            timestamp_ms: 0,
        }
    }

    fn mk_proc(pid: u32, name: &str, ws_mb: u64) -> ProcessInfo {
        ProcessInfo {
            identity: ProcessIdentity::new(pid, pid as u64 * 100),
            pid,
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
    fn default_bulk_scope_cleans_all_eligible_user_processes_respecting_exclusions_and_session0() {
        let mut cleaner = AutoMemoryCleaner::new();
        let cfg = AutoMemoryCleanSettings {
            enabled: true,
            memory_threshold_pct: 85.0,
            hysteresis_pct: 5.0,
            duration_secs: 10,
            interval_secs: 60,
            cooldown_secs: 120,
            min_working_set_mb: 32,
            excluded_processes: vec!["postgres.exe".into()],
            ..Default::default()
        };
        assert_eq!(cfg.clean_scope, AutoMemoryCleanScope::AllUserProcesses);

        let mut svc_proc = mk_proc(400, "customsvc.exe", 256);
        svc_proc.session_id = Some(0);
        let procs = vec![
            mk_proc(100, "chrome.exe", 512),
            mk_proc(200, "notepad.exe", 128),
            mk_proc(250, "tiny.exe", 8), // below 32 MiB threshold
            mk_proc(300, "postgres.exe", 1024), // excluded
            svc_proc, // Session 0 service -> skipped
        ];

        assert!(cleaner
            .evaluate_targets(0, &mk_mem(88.0, 2000), &procs, &cfg, 9999)
            .is_empty());

        let targets = cleaner.evaluate_targets(10_000, &mk_mem(88.0, 2000), &procs, &cfg, 9999);
        let names: Vec<&str> = targets.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["chrome.exe", "notepad.exe"]);
    }

    #[test]
    fn enforces_duration_hysteresis_cooldown_and_allowlist() {
        let mut cleaner = AutoMemoryCleaner::new();
        let cfg = AutoMemoryCleanSettings {
            enabled: true,
            clean_scope: AutoMemoryCleanScope::AllowlistOnly,
            memory_threshold_pct: 85.0,
            hysteresis_pct: 5.0,
            duration_secs: 10,
            interval_secs: 60,
            cooldown_secs: 120,
            allowed_processes: vec!["chrome.exe".into()],
            excluded_processes: vec!["postgres.exe".into()],
            ..Default::default()
        };

        let procs = vec![
            mk_proc(100, "chrome.exe", 512),
            mk_proc(200, "notepad.exe", 128),
            mk_proc(300, "postgres.exe", 1024),
        ];

        // High pressure starts at t=0; before 10s -> no clean
        assert!(cleaner
            .evaluate_targets(0, &mk_mem(88.0, 2000), &procs, &cfg, 9999)
            .is_empty());
        assert!(cleaner
            .evaluate_targets(9_000, &mk_mem(88.0, 2000), &procs, &cfg, 9999)
            .is_empty());

        // At t=10s -> triggers ONLY on allowlisted chrome.exe
        let targets = cleaner.evaluate_targets(10_000, &mk_mem(88.0, 2000), &procs, &cfg, 9999);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].name, "chrome.exe");

        // Within interval/cooldown -> no repeat clean
        assert!(cleaner
            .evaluate_targets(30_000, &mk_mem(90.0, 1500), &procs, &cfg, 9999)
            .is_empty());
        assert!(cleaner
            .evaluate_targets(80_000, &mk_mem(90.0, 1500), &procs, &cfg, 9999)
            .is_empty());

        // After cooldown (10s + 120s = 130s) -> eligible again
        let targets2 = cleaner.evaluate_targets(135_000, &mk_mem(90.0, 1500), &procs, &cfg, 9999);
        assert_eq!(targets2.len(), 1);
    }
}
