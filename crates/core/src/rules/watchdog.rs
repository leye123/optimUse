//! Pure Watchdog sustained-threshold & cooldown evaluator (deterministic & unit-testable).

use std::collections::{HashMap, HashSet};

use optimizer_common::{is_protected_process_name, OptimizerError, Result};

use crate::models::{ProcessIdentity, ProcessInfo, WatchdogMetric, WatchdogRule};

/// Trigger emitted by `WatchdogEvaluator` when a rule's sustained threshold & cooldown are satisfied.
#[derive(Debug, Clone)]
pub struct WatchdogTrigger {
    pub rule: WatchdogRule,
    pub process: ProcessInfo,
    pub observed_value: f64,
}

/// Validates a Watchdog rule definition before persistence.
pub fn validate_watchdog_rule(rule: &WatchdogRule) -> Result<()> {
    if rule.name.trim().is_empty() {
        return Err(OptimizerError::InvalidArgument(
            "Watchdog rule name must not be empty".to_string(),
        ));
    }
    let target = rule.process_name.trim();
    if target.is_empty() {
        return Err(OptimizerError::InvalidArgument(
            "Watchdog target process name must not be empty (use '*' for all user processes)"
                .to_string(),
        ));
    }
    if target != "*" && is_protected_process_name(target) {
        return Err(OptimizerError::ProtectedProcess {
            name: target.to_string(),
            reason: "Watchdog rules cannot target protected Windows critical/security processes"
                .to_string(),
        });
    }
    match rule.metric {
        WatchdogMetric::CpuNormalizedPct => {
            if !(1.0..=100.0).contains(&rule.threshold) {
                return Err(OptimizerError::InvalidArgument(
                    "CPU Watchdog threshold must be between 1% and 100%".to_string(),
                ));
            }
        }
        WatchdogMetric::WorkingSetMb => {
            if !(32.0..=1_048_576.0).contains(&rule.threshold) {
                return Err(OptimizerError::InvalidArgument(
                    "Memory Watchdog threshold must be at least 32 MiB".to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Stateful per-process duration & cooldown evaluator for Watchdog rules.
/// Uses strictly monotonic milliseconds (`u64`) to prevent wall-clock jump hazards.
#[derive(Debug, Default)]
pub struct WatchdogEvaluator {
    exceeded_since_mono_ms: HashMap<(ProcessIdentity, String), u64>,
    last_triggered_mono_ms: HashMap<(ProcessIdentity, String), u64>,
}

impl WatchdogEvaluator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates one monitoring tick using monotonic `mono_ms` and returns rules firing on this tick.
    pub fn evaluate(
        &mut self,
        mono_ms: u64,
        rules: &[WatchdogRule],
        processes: &[ProcessInfo],
        self_pid: u32,
    ) -> Vec<WatchdogTrigger> {
        let live_ids: HashSet<ProcessIdentity> = processes.iter().map(|p| p.identity).collect();
        let active_rule_ids: HashSet<&str> = rules
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.id.as_str())
            .collect();

        self.exceeded_since_mono_ms
            .retain(|(id, rid), _| live_ids.contains(id) && active_rule_ids.contains(rid.as_str()));
        self.last_triggered_mono_ms
            .retain(|(id, rid), _| live_ids.contains(id) && active_rule_ids.contains(rid.as_str()));

        let mut triggers = Vec::new();

        for rule in rules.iter().filter(|r| r.enabled) {
            let target = rule.process_name.trim();
            let match_all = target == "*";
            let dur_ms = rule.duration_secs.max(1).saturating_mul(1000);
            let cooldown_ms = rule.cooldown_secs.max(10).saturating_mul(1000);

            for proc_info in processes {
                if proc_info.is_protected
                    || proc_info.is_critical
                    || proc_info.pid == self_pid
                    || proc_info.pid == 0
                    || proc_info.pid == 4
                {
                    continue;
                }

                if !match_all && !proc_info.name.eq_ignore_ascii_case(target) {
                    continue;
                }

                let observed = match rule.metric {
                    WatchdogMetric::CpuNormalizedPct => proc_info.cpu_usage_normalized_pct as f64,
                    WatchdogMetric::WorkingSetMb => {
                        proc_info.working_set_bytes as f64 / (1024.0 * 1024.0)
                    }
                };

                let key = (proc_info.identity, rule.id.clone());
                if observed < rule.threshold {
                    self.exceeded_since_mono_ms.remove(&key);
                    continue;
                }

                let since = *self.exceeded_since_mono_ms.entry(key.clone()).or_insert(mono_ms);
                if mono_ms.saturating_sub(since) < dur_ms {
                    continue;
                }

                if let Some(&last) = self.last_triggered_mono_ms.get(&key)
                    && mono_ms.saturating_sub(last) < cooldown_ms {
                        continue;
                    }

                self.last_triggered_mono_ms.insert(key, mono_ms);
                triggers.push(WatchdogTrigger {
                    rule: rule.clone(),
                    process: proc_info.clone(),
                    observed_value: observed,
                });
            }
        }

        triggers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PriorityClass, ProcessStatus, WatchdogAction};

    fn sample_proc(pid: u32, name: &str, cpu: f32, ws_mb: u64) -> ProcessInfo {
        ProcessInfo {
            identity: ProcessIdentity::new(pid, pid as u64 * 1000),
            pid,
            parent_pid: 1,
            name: name.to_string(),
            exe_path: None,
            start_time_unix_ms: None,
            cpu_usage_normalized_pct: cpu,
            cpu_usage_single_core_pct: cpu * 8.0,
            working_set_bytes: ws_mb * 1024 * 1024,
            peak_working_set_bytes: ws_mb * 1024 * 1024,
            private_bytes: ws_mb * 1024 * 1024,
            pagefile_usage_bytes: ws_mb * 1024 * 1024,
            thread_count: 4,
            handle_count: 100,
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
    fn watchdog_enforces_duration_and_cooldown() {
        let mut eval = WatchdogEvaluator::new();
        let mut rule = WatchdogRule::new(
            "High RAM Browser",
            "chrome.exe",
            WatchdogMetric::WorkingSetMb,
            2048.0,
            WatchdogAction::EmptyWorkingSet,
        );
        rule.duration_secs = 5;
        rule.cooldown_secs = 60;
        assert!(validate_watchdog_rule(&rule).is_ok());

        let procs = vec![sample_proc(500, "chrome.exe", 5.0, 2500)];

        // t=0..4s: not sustained yet
        assert!(eval.evaluate(0, &[rule.clone()], &procs, 9999).is_empty());
        assert!(eval.evaluate(4_000, &[rule.clone()], &procs, 9999).is_empty());

        // t=5s: fires!
        let fired = eval.evaluate(5_000, &[rule.clone()], &procs, 9999);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].process.pid, 500);

        // t=30s: in cooldown -> suppressed
        assert!(eval.evaluate(30_000, &[rule.clone()], &procs, 9999).is_empty());

        // t=66s: cooldown elapsed -> fires again
        let fired2 = eval.evaluate(66_000, &[rule], &procs, 9999);
        assert_eq!(fired2.len(), 1);
    }
}
