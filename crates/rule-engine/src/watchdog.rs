//! Watchdog rule executor triggering alerts, conservative priority step-downs,
//! and/or working set trimming when processes exceed sustained CPU or memory thresholds.

use std::collections::VecDeque;

use optimizer_core::{
    MemoryPlatform, OperationLogEntry, ProcessInfo, ProcessPlatform, SavedProcessState,
    WatchdogAction, WatchdogAlertEvent, WatchdogEvaluator, WatchdogMetric, WatchdogRule,
};
use optimizer_memory::MemoryManager;
use optimizer_process::ProcessManager;
use parking_lot::Mutex;
use uuid::Uuid;

const MAX_RECENT_ALERTS: usize = 100;

struct WatchdogInner {
    rules: Vec<WatchdogRule>,
    evaluator: WatchdogEvaluator,
    recent_alerts: VecDeque<WatchdogAlertEvent>,
}

/// Executes persisted Watchdog rules on each monitoring tick and buffers recent alert events.
pub struct WatchdogExecutor {
    self_pid: u32,
    inner: Mutex<WatchdogInner>,
}

impl Default for WatchdogExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl WatchdogExecutor {
    pub fn new() -> Self {
        Self {
            self_pid: std::process::id(),
            inner: Mutex::new(WatchdogInner {
                rules: Vec::new(),
                evaluator: WatchdogEvaluator::new(),
                recent_alerts: VecDeque::with_capacity(MAX_RECENT_ALERTS),
            }),
        }
    }

    pub fn set_rules(&self, rules: Vec<WatchdogRule>) {
        self.inner.lock().rules = rules;
    }

    pub fn list_rules(&self) -> Vec<WatchdogRule> {
        self.inner.lock().rules.clone()
    }

    pub fn recent_alerts(&self) -> Vec<WatchdogAlertEvent> {
        self.inner.lock().recent_alerts.iter().cloned().collect()
    }

    /// Evaluates active Watchdog rules using monotonic `mono_ms` for durations/cooldowns
    /// and wall-clock `wall_ms` strictly for alert display timestamps.
    pub fn evaluate_tick<P: ProcessPlatform, M: MemoryPlatform>(
        &self,
        mono_ms: u64,
        wall_ms: i64,
        processes: &[ProcessInfo],
        process_mgr: &ProcessManager<P>,
        memory_mgr: &MemoryManager<M>,
    ) -> (Vec<WatchdogAlertEvent>, Vec<OperationLogEntry>, Vec<SavedProcessState>) {
        let triggers = {
            let mut g = self.inner.lock();
            let rules = g.rules.clone();
            g.evaluator.evaluate(mono_ms, &rules, processes, self.self_pid)
        };

        let mut alerts = Vec::with_capacity(triggers.len());
        let mut logs = Vec::with_capacity(triggers.len());
        let mut saved_states = Vec::new();

        for trig in triggers {
            let proc_info = trig.process;
            let rule = trig.rule;
            let mut action_parts: Vec<String> = Vec::new();
            let mut ok = true;

            match rule.action {
                WatchdogAction::NotifyOnly => {
                    action_parts.push("alert_notified".to_string());
                }
                WatchdogAction::EmptyWorkingSet => {
                    let (res, _) = memory_mgr.clean_process_working_set(
                        proc_info.identity,
                        &proc_info.name,
                        proc_info.is_critical,
                        true,
                        "watchdog",
                    );
                    if res.success {
                        action_parts.push(format!(
                            "WS trimmed {} -> {} MiB",
                            res.before_working_set_bytes / (1024 * 1024),
                            res.after_working_set_bytes / (1024 * 1024)
                        ));
                    } else {
                        ok = false;
                        action_parts.push(res.error.unwrap_or_else(|| "WS trim failed".into()));
                    }
                }
                WatchdogAction::LowerPriority => {
                    if let Some(curr) = proc_info.priority {
                        if let Some(stepped) = curr.conservative_throttle_target() {
                            match process_mgr.set_priority(
                                proc_info.pid,
                                stepped,
                                false,
                                &format!("watchdog:{}", rule.id),
                                "watchdog",
                            ) {
                                Ok((verified, _, saved)) => {
                                    action_parts.push(format!("priority -> {}", verified.as_str()));
                                    if let Some(s) = saved {
                                        saved_states.push(s);
                                    }
                                }
                                Err(e) => {
                                    ok = false;
                                    action_parts.push(format!("priority error: {e}"));
                                }
                            }
                        } else {
                            action_parts.push("priority already conservative".to_string());
                        }
                    }
                }
                WatchdogAction::CleanAndLowerPriority => {
                    let (res, _) = memory_mgr.clean_process_working_set(
                        proc_info.identity,
                        &proc_info.name,
                        proc_info.is_critical,
                        true,
                        "watchdog",
                    );
                    if res.success {
                        action_parts.push(format!(
                            "WS {} -> {} MiB",
                            res.before_working_set_bytes / (1024 * 1024),
                            res.after_working_set_bytes / (1024 * 1024)
                        ));
                    } else {
                        ok = false;
                        action_parts.push(res.error.unwrap_or_else(|| "WS trim failed".into()));
                    }

                    if let Some(curr) = proc_info.priority
                        && let Some(stepped) = curr.conservative_throttle_target() {
                            match process_mgr.set_priority(
                                proc_info.pid,
                                stepped,
                                false,
                                &format!("watchdog:{}", rule.id),
                                "watchdog",
                            ) {
                                Ok((verified, _, saved)) => {
                                    action_parts.push(format!("priority -> {}", verified.as_str()));
                                    if let Some(s) = saved {
                                        saved_states.push(s);
                                    }
                                }
                                Err(e) => {
                                    ok = false;
                                    action_parts.push(format!("priority error: {e}"));
                                }
                            }
                        }
                }
            }

            let action_result = action_parts.join("; ");
            let unit = match rule.metric {
                WatchdogMetric::CpuNormalizedPct => "%",
                WatchdogMetric::WorkingSetMb => " MiB",
            };

            let alert = WatchdogAlertEvent {
                id: Uuid::new_v4().to_string(),
                rule_id: rule.id.clone(),
                rule_name: rule.name.clone(),
                pid: proc_info.pid,
                process_name: proc_info.name.clone(),
                metric: rule.metric,
                observed_value: trig.observed_value,
                threshold: rule.threshold,
                action: rule.action,
                action_result: action_result.clone(),
                success: ok,
                timestamp_ms: wall_ms,
            };

            let mut log = OperationLogEntry::new("watchdog", format!("watchdog: {}", rule.name), "watchdog");
            log.target_pid = Some(proc_info.pid);
            log.target_process = Some(proc_info.name);
            log.before_value = Some(format!(
                "{:.1}{unit} >= {:.1}{unit}",
                trig.observed_value, rule.threshold
            ));
            log.after_value = Some(action_result);
            log.success = ok;

            {
                let mut g = self.inner.lock();
                if g.recent_alerts.len() >= MAX_RECENT_ALERTS {
                    g.recent_alerts.pop_front();
                }
                g.recent_alerts.push_back(alert.clone());
            }

            alerts.push(alert);
            logs.push(log);
        }

        (alerts, logs, saved_states)
    }
}
