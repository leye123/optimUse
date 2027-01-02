//! Periodic background monitoring loops for `ServiceRuntime`:
//! - Process enumeration, automated rules, dynamic CPU scheduler (guarded by `MetricStatus`),
//!   Watchdog evaluation, and Performance/Game mode controller.
//! - System snapshot telemetry, conservative automatic memory cleaning, batched SQLite flush,
//!   and retention cleanup.

use std::sync::atomic::Ordering;
use std::time::Duration;

use optimizer_common::utc_now_ms;
use optimizer_core::{MemoryHistoryPoint, MetricStatus, OperationLogEntry, SystemHistoryPoint};
use optimizer_monitor::MonitorAutomationFlags;
use optimizer_storage::ProcessHistoryRow;

use super::ServiceRuntime;

impl ServiceRuntime {
    pub(crate) fn metric_max_stale(&self) -> Duration {
        let interval = self.config.read().system_refresh_interval_ms;
        Duration::from_millis(interval.saturating_mul(4).clamp(5_000, 30_000))
    }

    pub(crate) fn tick_processes_and_rules(&self) {
        if let Err(err) = self.process_mgr.refresh() {
            tracing::warn!(error = %err, "Process enumeration tick failed");
            return;
        }

        let procs = self.process_mgr.list_processes();
        let cfg = self.config.read().clone();
        let mono_ms = self.clock.now_ms();
        let wall_ms = utc_now_ms();

        // Explicit CPU telemetry health check (never masquerade missing/stale metrics as 0% CPU!).
        let cpu_metric = self.system_monitor.cpu_metric_status(self.metric_max_stale());
        self.track_metric_health_transition(&cpu_metric);

        // Resolve effective foreground PID using monotonic-TTL verified GUI report.
        let override_fg_pid = self.foreground.effective_pid();

        // Evaluate automated process rules + dynamic CPU scheduler (strictly monotonic time).
        let (rule_logs, saved_states) = self.rule_engine.evaluate_tick(
            mono_ms,
            &cpu_metric,
            &procs,
            cfg.rules_auto_apply,
            &cfg.dynamic_scheduler,
            override_fg_pid,
            &self.platform,
            &self.platform,
            &self.process_mgr,
            &self.memory_mgr,
        );

        for s in saved_states {
            let _ = self.storage.save_process_state(&s);
        }
        for l in rule_logs {
            self.batch_buffer.push_log(l);
        }

        // Evaluate Watchdog rules (monotonic duration/cooldown + wall-clock alert timestamp).
        let (_wd_alerts, wd_logs, wd_saved) = self.watchdog.evaluate_tick(
            mono_ms,
            wall_ms,
            &procs,
            &self.process_mgr,
            &self.memory_mgr,
        );
        for s in wd_saved {
            let _ = self.storage.save_process_state(&s);
        }
        for l in wd_logs {
            self.batch_buffer.push_log(l);
        }

        // Evaluate Performance / Game mode automatic transitions.
        let (mode_logs, mode_saved) = self.mode_controller.tick(
            &procs,
            &self.platform,
            &self.platform,
            &self.process_mgr,
        );
        for s in mode_saved {
            let _ = self.storage.save_process_state(&s);
        }
        for l in mode_logs {
            self.batch_buffer.push_log(l);
        }

        // Persist any changes to mode/rule power-plan rollback snapshots for crash recovery.
        self.sync_rollback_snapshots();

        // Record top 5 active processes for process_history (lightweight aggregation).
        let mut sorted = procs;
        sorted.sort_by(|a, b| {
            b.cpu_usage_normalized_pct
                .total_cmp(&a.cpu_usage_normalized_pct)
        });
        for p in sorted.into_iter().take(5) {
            if p.cpu_usage_normalized_pct >= 1.0 {
                self.batch_buffer.push_process(ProcessHistoryRow {
                    timestamp_ms: wall_ms,
                    pid: p.pid,
                    process_name: p.name,
                    cpu_normalized_pct: p.cpu_usage_normalized_pct,
                    working_set_bytes: p.working_set_bytes,
                    private_bytes: p.private_bytes,
                });
            }
        }
    }

    pub(crate) fn tick_system_and_memory(&self, should_flush: bool, should_purge: bool) {
        let cfg = self.config.read().clone();
        let procs = self.process_mgr.list_processes();
        let flags = MonitorAutomationFlags {
            active_performance_mode: self.mode_controller.active_mode_id(),
            rules_auto_apply: cfg.rules_auto_apply,
            dynamic_scheduler_enabled: cfg.dynamic_scheduler.enabled,
            dynamic_scheduler_dry_run: cfg.dynamic_scheduler.dry_run,
            auto_memory_clean_enabled: cfg.auto_memory_clean.enabled,
        };

        match self.system_monitor.collect_snapshot(&procs, &flags) {
            Ok(snap) => {
                self.batch_buffer.push_system(SystemHistoryPoint {
                    timestamp_ms: snap.timestamp_ms,
                    cpu_usage_pct: snap.total_cpu_usage_pct,
                    memory_usage_pct: snap.memory.memory_load_pct,
                    disk_usage_pct: snap.total_disk_usage_pct,
                    process_count: snap.process_count as u32,
                });
                self.batch_buffer.push_memory(MemoryHistoryPoint {
                    timestamp_ms: snap.memory.timestamp_ms,
                    total_physical_bytes: snap.memory.total_physical_bytes,
                    used_physical_bytes: snap.memory.used_physical_bytes,
                    available_physical_bytes: snap.memory.available_physical_bytes,
                    memory_load_pct: snap.memory.memory_load_pct,
                    commit_total_bytes: snap.memory.commit_total_bytes,
                    system_cache_bytes: snap.memory.system_cache_bytes,
                });

                // Evaluate conservative automatic memory cleaning using monotonic clock.
                let mono_ms = self.clock.now_ms();
                self.memory_mgr.update_effectiveness(mono_ms, &procs);
                let clean_results = self.memory_mgr.tick_auto_clean(
                    mono_ms,
                    &snap.memory,
                    &procs,
                    &cfg.auto_memory_clean,
                );
                for (_res, log) in clean_results {
                    self.batch_buffer.push_log(log);
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "System telemetry collection tick failed");
                self.system_monitor.record_collection_error(err.to_string());
            }
        }

        if should_flush {
            if let Err(e) = self.batch_buffer.flush(&self.storage) {
                tracing::warn!(error = %e, "Batched SQLite flush failed");
            }
        } else {
            let _ = self.batch_buffer.flush_if_needed(&self.storage);
        }

        if should_purge {
            if let Err(e) = self.storage.purge_old_data(cfg.history_retention_days) {
                tracing::warn!(error = %e, "Retention cleanup failed");
            }
            let pruned_logs = optimizer_common::cleanup_old_log_files(
                &self.paths.log_dir,
                cfg.history_retention_days,
            );
            if pruned_logs > 0 {
                tracing::info!(pruned_logs, "Pruned expired daily service log files");
            }
        }
    }

    fn track_metric_health_transition(&self, status: &MetricStatus<f32>) {
        let now_healthy = status.is_valid();
        let prev_healthy = self.metric_healthy_flag.swap(now_healthy, Ordering::Relaxed);
        if prev_healthy && !now_healthy {
            let detail = match status {
                MetricStatus::Unavailable => "System CPU metric unavailable".to_string(),
                MetricStatus::Stale => "System CPU metric became stale".to_string(),
                MetricStatus::Error(e) => format!("System CPU monitor error: {e}"),
                MetricStatus::Valid(_) => unreachable!(),
            };
            tracing::warn!(detail = %detail, "System CPU telemetry degraded; dynamic scheduling paused");
            let mut log = OperationLogEntry::new("service", "metric_health_degraded", "service");
            log.success = false;
            log.error_message = Some(detail);
            self.batch_buffer.push_log(log);
        } else if !prev_healthy && now_healthy {
            tracing::info!("System CPU telemetry recovered; dynamic scheduling resumed");
            let log = OperationLogEntry::new("service", "metric_health_recovered", "service");
            self.batch_buffer.push_log(log);
        }
    }
}
