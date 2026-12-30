//! Independent ProBalance-inspired dynamic CPU load scheduler state machine.
//!
//! Design principles (Section 4.2):
//! - Clean, independent state machine: `Normal -> CandidateObserved -> Throttled -> Cooldown -> Normal`.
//! - Hysteresis on both system load entry (`system_cpu_high_pct` for `system_high_duration_secs`)
//!   and recovery (`system_cpu_restore_pct` for `restore_duration_secs`) prevents priority oscillation.
//! - Protects foreground window process, user whitelist, critical/system processes, and self.
//! - Conservative single-step throttling (never lowers below `BelowNormal`).
//! - Defaults to Dry Run preview mode until explicitly armed by the user.
//! - On restore, only reverts if the process's current priority still equals our applied priority,
//!   so external user changes via Task Manager or other tools are never overwritten.

use std::collections::{HashMap, HashSet};

use optimizer_common::DynamicSchedulerSettings;
use serde::{Deserialize, Serialize};

use crate::models::{MetricStatus, PriorityClass, ProcessIdentity};

/// Input sample for a single process fed into the scheduler on each tick.
#[derive(Debug, Clone)]
pub struct SchedulerProcessSample {
    pub identity: ProcessIdentity,
    pub name: String,
    pub cpu_usage_normalized_pct: f32,
    pub current_priority: Option<PriorityClass>,
    pub is_protected: bool,
    pub is_critical: bool,
}

/// Per-process state machine node tracked by `DynamicCpuScheduler`.
/// All timestamps are strictly monotonic milliseconds (`MonotonicClock::now_ms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SchedulerProcessState {
    /// Process is above per-process CPU threshold while system is under high load.
    CandidateObserved { since_mono_ms: u64 },
    /// Process priority was lowered (or marked in dry-run) by the scheduler.
    Throttled {
        original_priority: PriorityClass,
        applied_priority: PriorityClass,
        throttled_at_mono_ms: u64,
        dry_run: bool,
    },
    /// Process was recently restored and cannot be throttled again until `until_mono_ms`.
    Cooldown { until_mono_ms: u64 },
}

/// Action emitted by `DynamicCpuScheduler::evaluate` for execution by the rule engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SchedulerAction {
    Throttle {
        identity: ProcessIdentity,
        process_name: String,
        original_priority: PriorityClass,
        target_priority: PriorityClass,
        dry_run: bool,
        reason: String,
    },
    Restore {
        identity: ProcessIdentity,
        process_name: String,
        restore_priority: PriorityClass,
        expected_applied_priority: PriorityClass,
        dry_run: bool,
        reason: String,
    },
}

/// Diagnostic snapshot exposed to UI and status endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicSchedulerSnapshot {
    pub enabled: bool,
    pub dry_run: bool,
    pub system_in_high_load: bool,
    pub throttled_count: usize,
    pub throttled_pids: Vec<u32>,
    #[serde(default = "default_metric_healthy")]
    pub metric_healthy: bool,
    #[serde(default)]
    pub metric_status_detail: Option<String>,
}

fn default_metric_healthy() -> bool {
    true
}

/// Stateful dynamic CPU scheduler engine (pure logic, fully deterministic for testing).
#[derive(Debug)]
pub struct DynamicCpuScheduler {
    system_high_since_mono_ms: Option<u64>,
    system_low_since_mono_ms: Option<u64>,
    system_in_high_load: bool,
    metric_healthy: bool,
    metric_status_detail: Option<String>,
    states: HashMap<ProcessIdentity, SchedulerProcessState>,
}

impl Default for DynamicCpuScheduler {
    fn default() -> Self {
        Self {
            system_high_since_mono_ms: None,
            system_low_since_mono_ms: None,
            system_in_high_load: false,
            metric_healthy: true,
            metric_status_detail: None,
            states: HashMap::new(),
        }
    }
}

impl DynamicCpuScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns whether a given process instance is currently throttled by the scheduler.
    pub fn is_throttled(&self, identity: &ProcessIdentity) -> bool {
        matches!(
            self.states.get(identity),
            Some(SchedulerProcessState::Throttled { .. })
        )
    }

    /// Returns a summary snapshot for status queries and UI indicators.
    pub fn snapshot(&self, settings: &DynamicSchedulerSettings) -> DynamicSchedulerSnapshot {
        let throttled_pids: Vec<u32> = self
            .states
            .iter()
            .filter_map(|(id, st)| match st {
                SchedulerProcessState::Throttled { .. } => Some(id.pid),
                _ => None,
            })
            .collect();

        DynamicSchedulerSnapshot {
            enabled: settings.enabled,
            dry_run: settings.dry_run,
            system_in_high_load: self.system_in_high_load,
            throttled_count: throttled_pids.len(),
            throttled_pids,
            metric_healthy: self.metric_healthy,
            metric_status_detail: self.metric_status_detail.clone(),
        }
    }

    /// Evaluates one monitoring tick using strictly monotonic milliseconds (`mono_ms`) and explicit
    /// `MetricStatus<f32>` system CPU health, returning ordered throttle/restore actions.
    pub fn evaluate(
        &mut self,
        mono_ms: u64,
        system_cpu: &MetricStatus<f32>,
        foreground_pid: Option<u32>,
        self_pid: u32,
        processes: &[SchedulerProcessSample],
        settings: &DynamicSchedulerSettings,
    ) -> Vec<SchedulerAction> {
        let mut actions = Vec::new();

        // Build fast lookup of live processes and prune exited instances.
        let live_map: HashMap<ProcessIdentity, &SchedulerProcessSample> =
            processes.iter().map(|p| (p.identity, p)).collect();
        self.states.retain(|id, _| live_map.contains_key(id));

        // If scheduler was disabled, restore any non-dry-run throttled processes safely.
        if !settings.enabled {
            self.system_high_since_mono_ms = None;
            self.system_low_since_mono_ms = None;
            self.system_in_high_load = false;
            self.metric_healthy = system_cpu.is_valid();
            self.metric_status_detail = metric_status_detail(system_cpu);

            let throttled_ids: Vec<ProcessIdentity> = self
                .states
                .iter()
                .filter_map(|(id, st)| match st {
                    SchedulerProcessState::Throttled { .. } => Some(*id),
                    _ => None,
                })
                .collect();

            for id in throttled_ids {
                if let Some(SchedulerProcessState::Throttled {
                    original_priority,
                    applied_priority,
                    dry_run,
                    ..
                }) = self.states.remove(&id)
                    && let Some(proc_sample) = live_map.get(&id)
                        && should_restore_priority(proc_sample.current_priority, applied_priority, dry_run)
                        {
                            actions.push(SchedulerAction::Restore {
                                identity: id,
                                process_name: proc_sample.name.clone(),
                                restore_priority: original_priority,
                                expected_applied_priority: applied_priority,
                                dry_run,
                                reason: "Dynamic scheduler disabled".to_string(),
                            });
                        }
            }
            return actions;
        }

        // Guard against unavailable, stale, or errored CPU telemetry:
        // NEVER treat missing metrics as 0% idle; pause scheduling decisions cleanly until valid.
        let system_cpu_pct = match system_cpu {
            MetricStatus::Valid(pct) if pct.is_finite() => {
                self.metric_healthy = true;
                self.metric_status_detail = None;
                *pct
            }
            other => {
                self.metric_healthy = false;
                self.metric_status_detail = metric_status_detail(other);
                self.system_high_since_mono_ms = None;
                self.system_low_since_mono_ms = None;
                return actions;
            }
        };

        // 1. Update system-wide load hysteresis state machine.
        self.update_system_load_state(mono_ms, system_cpu_pct, settings);

        let whitelist_lower: HashSet<String> = settings
            .whitelist
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .collect();

        // 2. If system recovered to low load, restore all throttled processes with cooldown.
        if !self.system_in_high_load {
            let cooldown_ms = settings.cooldown_secs.saturating_mul(1000);
            let throttled_ids: Vec<ProcessIdentity> = self
                .states
                .iter()
                .filter_map(|(id, st)| match st {
                    SchedulerProcessState::Throttled { .. } => Some(*id),
                    _ => None,
                })
                .collect();

            for id in throttled_ids {
                if let Some(SchedulerProcessState::Throttled {
                    original_priority,
                    applied_priority,
                    dry_run,
                    ..
                }) = self.states.remove(&id)
                {
                    self.states.insert(
                        id,
                        SchedulerProcessState::Cooldown {
                            until_mono_ms: mono_ms.saturating_add(cooldown_ms),
                        },
                    );
                    if let Some(proc_sample) = live_map.get(&id)
                        && should_restore_priority(
                            proc_sample.current_priority,
                            applied_priority,
                            dry_run,
                        ) {
                            actions.push(SchedulerAction::Restore {
                                identity: id,
                                process_name: proc_sample.name.clone(),
                                restore_priority: original_priority,
                                expected_applied_priority: applied_priority,
                                dry_run,
                                reason: format!(
                                    "System CPU recovered below {:.1}% for {}s",
                                    settings.system_cpu_restore_pct, settings.restore_duration_secs
                                ),
                            });
                        }
                }
            }

            // Clear stale candidate observations when system is no longer under high load.
            self.states.retain(|_, st| {
                !matches!(st, SchedulerProcessState::CandidateObserved { .. })
            });
            return actions;
        }

        // 3. System is in sustained high load — evaluate each process.
        let proc_duration_ms = settings.process_high_duration_secs.saturating_mul(1000);
        let cooldown_ms = settings.cooldown_secs.saturating_mul(1000);

        for proc_sample in processes {
            let id = proc_sample.identity;
            let is_foreground = settings.protect_foreground
                && foreground_pid.map(|fg| fg == id.pid).unwrap_or(false);
            let is_whitelisted =
                whitelist_lower.contains(&proc_sample.name.to_ascii_lowercase());

            // If a throttled process became foreground or whitelisted, restore it immediately!
            if is_foreground || is_whitelisted {
                if let Some(SchedulerProcessState::Throttled {
                    original_priority,
                    applied_priority,
                    dry_run,
                    ..
                }) = self.states.get(&id).cloned()
                {
                    self.states.insert(
                        id,
                        SchedulerProcessState::Cooldown {
                            until_mono_ms: mono_ms.saturating_add(cooldown_ms),
                        },
                    );
                    if should_restore_priority(
                        proc_sample.current_priority,
                        applied_priority,
                        dry_run,
                    ) {
                        actions.push(SchedulerAction::Restore {
                            identity: id,
                            process_name: proc_sample.name.clone(),
                            restore_priority: original_priority,
                            expected_applied_priority: applied_priority,
                            dry_run,
                            reason: if is_foreground {
                                "Process became foreground window".to_string()
                            } else {
                                "Process added to scheduler whitelist".to_string()
                            },
                        });
                    }
                } else {
                    self.states.remove(&id);
                }
                continue;
            }

            // Skip protected, critical, and self processes unconditionally.
            if proc_sample.is_protected
                || proc_sample.is_critical
                || id.pid == self_pid
                || id.pid == 0
                || id.pid == 4
            {
                continue;
            }

            // Advance per-process state machine.
            match self.states.get(&id).cloned() {
                Some(SchedulerProcessState::Cooldown { until_mono_ms }) => {
                    if mono_ms >= until_mono_ms {
                        self.states.remove(&id);
                    }
                }
                Some(SchedulerProcessState::Throttled { .. }) => {
                    // Already throttled; never throttle repeatedly or lower infinitely.
                }
                Some(SchedulerProcessState::CandidateObserved { since_mono_ms }) => {
                    if proc_sample.cpu_usage_normalized_pct < settings.process_cpu_high_pct {
                        self.states.remove(&id);
                    } else if mono_ms.saturating_sub(since_mono_ms) >= proc_duration_ms
                        && let Some(orig) = proc_sample.current_priority
                            && let Some(target) = orig.conservative_throttle_target() {
                                self.states.insert(
                                    id,
                                    SchedulerProcessState::Throttled {
                                        original_priority: orig,
                                        applied_priority: target,
                                        throttled_at_mono_ms: mono_ms,
                                        dry_run: settings.dry_run,
                                    },
                                );
                                actions.push(SchedulerAction::Throttle {
                                    identity: id,
                                    process_name: proc_sample.name.clone(),
                                    original_priority: orig,
                                    target_priority: target,
                                    dry_run: settings.dry_run,
                                    reason: format!(
                                        "System CPU {:.1}% >= {:.1}% and background process CPU {:.1}% >= {:.1}% for {}s",
                                        system_cpu_pct,
                                        settings.system_cpu_high_pct,
                                        proc_sample.cpu_usage_normalized_pct,
                                        settings.process_cpu_high_pct,
                                        settings.process_high_duration_secs
                                    ),
                                });
                            }
                }
                None => {
                    if proc_sample.cpu_usage_normalized_pct >= settings.process_cpu_high_pct {
                        self.states.insert(
                            id,
                            SchedulerProcessState::CandidateObserved {
                                since_mono_ms: mono_ms,
                            },
                        );
                    }
                }
            }
        }

        actions
    }

    fn update_system_load_state(
        &mut self,
        mono_ms: u64,
        system_cpu_pct: f32,
        settings: &DynamicSchedulerSettings,
    ) {
        let high_dur_ms = settings.system_high_duration_secs.saturating_mul(1000);
        let restore_dur_ms = settings.restore_duration_secs.saturating_mul(1000);

        if !self.system_in_high_load {
            self.system_low_since_mono_ms = None;
            if system_cpu_pct >= settings.system_cpu_high_pct {
                let since = *self.system_high_since_mono_ms.get_or_insert(mono_ms);
                if mono_ms.saturating_sub(since) >= high_dur_ms {
                    self.system_in_high_load = true;
                }
            } else {
                self.system_high_since_mono_ms = None;
            }
        } else {
            self.system_high_since_mono_ms = None;
            if system_cpu_pct <= settings.system_cpu_restore_pct {
                let since = *self.system_low_since_mono_ms.get_or_insert(mono_ms);
                if mono_ms.saturating_sub(since) >= restore_dur_ms {
                    self.system_in_high_load = false;
                    self.system_low_since_mono_ms = None;
                }
            } else {
                self.system_low_since_mono_ms = None;
            }
        }
    }
}

fn metric_status_detail(status: &MetricStatus<f32>) -> Option<String> {
    match status {
        MetricStatus::Valid(v) if v.is_finite() => None,
        MetricStatus::Valid(_) => Some("System CPU metric returned non-finite value".to_string()),
        MetricStatus::Unavailable => Some("System CPU metric unavailable".to_string()),
        MetricStatus::Stale => Some("System CPU metric is stale; scheduling paused".to_string()),
        MetricStatus::Error(e) => Some(format!("System CPU monitor error: {e}")),
    }
}

/// Ensures we only restore a process's priority if it still holds the priority we applied
/// (or in dry-run where OS priority wasn't actually changed).
fn should_restore_priority(
    current: Option<PriorityClass>,
    applied: PriorityClass,
    dry_run: bool,
) -> bool {
    if dry_run {
        return true;
    }
    current == Some(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sample(pid: u32, name: &str, cpu: f32, prio: PriorityClass) -> SchedulerProcessSample {
        SchedulerProcessSample {
            identity: ProcessIdentity::new(pid, 1000 + pid as u64),
            name: name.to_string(),
            cpu_usage_normalized_pct: cpu,
            current_priority: Some(prio),
            is_protected: false,
            is_critical: false,
        }
    }

    #[test]
    fn full_throttle_restore_cooldown_and_foreground_protection_lifecycle() {
        let mut sched = DynamicCpuScheduler::new();
        let cfg = DynamicSchedulerSettings {
            enabled: true,
            dry_run: false,
            system_cpu_high_pct: 85.0,
            system_high_duration_secs: 5,
            process_cpu_high_pct: 20.0,
            process_high_duration_secs: 10,
            system_cpu_restore_pct: 65.0,
            restore_duration_secs: 5,
            cooldown_secs: 30,
            ..Default::default()
        };

        let heavy_bg = mk_sample(2000, "encoder.exe", 35.0, PriorityClass::Normal);
        let heavy_fg = mk_sample(3000, "game.exe", 45.0, PriorityClass::Normal);
        let procs = vec![heavy_bg.clone(), heavy_fg.clone()];

        // t=0..4s: system high load building up (< 5s)
        assert!(sched
            .evaluate(0, &MetricStatus::Valid(90.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());
        assert!(sched
            .evaluate(4_000, &MetricStatus::Valid(90.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());

        // t=5s: system enters high load; encoder.exe starts CandidateObserved
        assert!(sched
            .evaluate(5_000, &MetricStatus::Valid(90.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());

        // t=14s: encoder.exe observed 9s (<10s)
        assert!(sched
            .evaluate(14_000, &MetricStatus::Valid(90.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());

        // t=15s: encoder.exe observed 10s -> throttled to BelowNormal; game.exe untouched (foreground!)
        let actions = sched.evaluate(15_000, &MetricStatus::Valid(90.0), Some(3000), 9999, &procs, &cfg);
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            SchedulerAction::Throttle {
                identity,
                original_priority,
                target_priority,
                dry_run,
                ..
            } => {
                assert_eq!(identity.pid, 2000);
                assert_eq!(*original_priority, PriorityClass::Normal);
                assert_eq!(*target_priority, PriorityClass::BelowNormal);
                assert!(!dry_run);
            }
            other => panic!("Expected Throttle, got {:?}", other),
        }

        // Now encoder.exe reflects BelowNormal; stays throttled without re-throttling.
        let mut procs_after = procs.clone();
        procs_after[0].current_priority = Some(PriorityClass::BelowNormal);
        assert!(sched
            .evaluate(20_000, &MetricStatus::Valid(88.0), Some(3000), 9999, &procs_after, &cfg)
            .is_empty());

        // System CPU drops to 50% at t=25s, stays low until t=30s -> Restore!
        assert!(sched
            .evaluate(25_000, &MetricStatus::Valid(50.0), Some(3000), 9999, &procs_after, &cfg)
            .is_empty());
        let restore_actions =
            sched.evaluate(30_000, &MetricStatus::Valid(50.0), Some(3000), 9999, &procs_after, &cfg);
        assert_eq!(restore_actions.len(), 1);
        assert!(matches!(
            restore_actions[0],
            SchedulerAction::Restore {
                restore_priority: PriorityClass::Normal,
                ..
            }
        ));

        // During cooldown (30s..60s), encoder.exe must NOT be re-throttled even if CPU spikes.
        assert!(sched
            .evaluate(31_000, &MetricStatus::Valid(95.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());
        assert!(sched
            .evaluate(36_000, &MetricStatus::Valid(95.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());
        assert!(sched
            .evaluate(50_000, &MetricStatus::Valid(95.0), Some(3000), 9999, &procs, &cfg)
            .is_empty());
    }

    #[test]
    fn skips_restore_when_user_externally_modified_priority() {
        let mut sched = DynamicCpuScheduler::new();
        let cfg = DynamicSchedulerSettings {
            enabled: true,
            dry_run: false,
            system_high_duration_secs: 2,
            process_high_duration_secs: 2,
            restore_duration_secs: 2,
            ..Default::default()
        };

        let p = mk_sample(4000, "worker.exe", 40.0, PriorityClass::Normal);
        sched.evaluate(0, &MetricStatus::Valid(95.0), None, 9999, std::slice::from_ref(&p), &cfg);
        sched.evaluate(2_000, &MetricStatus::Valid(95.0), None, 9999, std::slice::from_ref(&p), &cfg);
        let throttled = sched.evaluate(4_000, &MetricStatus::Valid(95.0), None, 9999, std::slice::from_ref(&p), &cfg);
        assert_eq!(throttled.len(), 1);

        // User manually changed worker.exe to High via Task Manager!
        let mut modified = p.clone();
        modified.current_priority = Some(PriorityClass::High);
        sched.evaluate(6_000, &MetricStatus::Valid(40.0), None, 9999, &[modified.clone()], &cfg);
        let restore = sched.evaluate(8_000, &MetricStatus::Valid(40.0), None, 9999, &[modified], &cfg);
        // Must NOT overwrite user's manual High priority!
        assert!(restore.is_empty());
    }

    #[test]
    fn pauses_decisions_when_cpu_metric_is_stale_or_unavailable() {
        let mut sched = DynamicCpuScheduler::new();
        let cfg = DynamicSchedulerSettings {
            enabled: true,
            dry_run: false,
            system_high_duration_secs: 2,
            process_high_duration_secs: 2,
            restore_duration_secs: 2,
            ..Default::default()
        };

        let mut p = mk_sample(4100, "worker.exe", 40.0, PriorityClass::Normal);
        sched.evaluate(0, &MetricStatus::Valid(95.0), None, 9999, &[p.clone()], &cfg);
        sched.evaluate(2_000, &MetricStatus::Valid(95.0), None, 9999, &[p.clone()], &cfg);
        let throttled = sched.evaluate(4_000, &MetricStatus::Valid(95.0), None, 9999, &[p.clone()], &cfg);
        assert_eq!(throttled.len(), 1);
        p.current_priority = Some(PriorityClass::BelowNormal);

        // Telemetry becomes stale/unavailable for 20s -> must NOT mistake it for 0% CPU and restore!
        assert!(sched
            .evaluate(10_000, &MetricStatus::Stale, None, 9999, &[p.clone()], &cfg)
            .is_empty());
        assert!(sched
            .evaluate(25_000, &MetricStatus::Unavailable, None, 9999, &[p.clone()], &cfg)
            .is_empty());
        let snap = sched.snapshot(&cfg);
        assert!(!snap.metric_healthy);
        assert!(snap.metric_status_detail.is_some());
        assert_eq!(snap.throttled_count, 1);

        // Telemetry recovers healthy & low -> now cleanly restores after restore_duration_secs.
        assert!(sched
            .evaluate(30_000, &MetricStatus::Valid(30.0), None, 9999, &[p.clone()], &cfg)
            .is_empty());
        let restored = sched.evaluate(32_000, &MetricStatus::Valid(30.0), None, 9999, &[p], &cfg);
        assert_eq!(restored.len(), 1);
        assert!(sched.snapshot(&cfg).metric_healthy);
    }
}
