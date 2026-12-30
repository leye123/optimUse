//! Multi-core aware per-process CPU percentage calculation and bounded history tracking.
//!
//! Tracks each process strictly by `ProcessIdentity(pid, creation_time_100ns)` so PID reuse
//! resets delta state cleanly instead of producing bogus CPU spikes.

use std::collections::{HashMap, HashSet, VecDeque};

use optimizer_core::{ProcessHistoryPoint, ProcessIdentity};

const DEFAULT_HISTORY_CAPACITY: usize = 120;

#[derive(Debug, Clone, Copy)]
struct PrevCpuSample {
    total_cpu_100ns: u64,
    sampled_mono_ms: u64,
}

/// Computed normalized and single-core CPU percentages for one process sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuSampleResult {
    /// Percentage normalized across all logical processors (0.0 ..= 100.0).
    pub normalized_pct: f32,
    /// Percentage relative to one logical core (0.0 ..= 100.0 * logical_cpus).
    pub single_core_pct: f32,
}

/// Stateful per-process CPU delta tracker with automatic pruning of exited processes.
#[derive(Debug)]
pub struct ProcessCpuTracker {
    logical_cpus: u32,
    history_capacity: usize,
    previous: HashMap<ProcessIdentity, PrevCpuSample>,
    history: HashMap<ProcessIdentity, VecDeque<ProcessHistoryPoint>>,
}

impl ProcessCpuTracker {
    pub fn new(logical_cpus: u32) -> Self {
        Self {
            logical_cpus: logical_cpus.max(1),
            history_capacity: DEFAULT_HISTORY_CAPACITY,
            previous: HashMap::with_capacity(256),
            history: HashMap::with_capacity(256),
        }
    }

    /// Computes normalized & single-core CPU percentages using strictly monotonic `mono_ms`
    /// for the elapsed interval (immune to system wall-clock jumps), while stamping display
    /// history rows with `wall_timestamp_ms`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_sample(
        &mut self,
        identity: ProcessIdentity,
        kernel_100ns: u64,
        user_100ns: u64,
        working_set_bytes: u64,
        private_bytes: u64,
        mono_ms: u64,
        wall_timestamp_ms: i64,
    ) -> CpuSampleResult {
        let total_cpu_100ns = kernel_100ns.saturating_add(user_100ns);

        let result = if let Some(prev) = self.previous.get(&identity) {
            let dt_ms = mono_ms.saturating_sub(prev.sampled_mono_ms);
            if dt_ms > 0 {
                let dt_100ns = dt_ms.saturating_mul(10_000);
                let d_cpu = total_cpu_100ns.saturating_sub(prev.total_cpu_100ns);
                let max_single = 100.0 * (self.logical_cpus as f64);
                let single = ((d_cpu as f64 / dt_100ns as f64) * 100.0).clamp(0.0, max_single);
                let normalized = (single / self.logical_cpus as f64).clamp(0.0, 100.0);
                CpuSampleResult {
                    normalized_pct: normalized as f32,
                    single_core_pct: single as f32,
                }
            } else {
                CpuSampleResult {
                    normalized_pct: 0.0,
                    single_core_pct: 0.0,
                }
            }
        } else {
            CpuSampleResult {
                normalized_pct: 0.0,
                single_core_pct: 0.0,
            }
        };

        self.previous.insert(
            identity,
            PrevCpuSample {
                total_cpu_100ns,
                sampled_mono_ms: mono_ms,
            },
        );

        let ring = self
            .history
            .entry(identity)
            .or_insert_with(|| VecDeque::with_capacity(self.history_capacity));
        if ring.len() >= self.history_capacity {
            ring.pop_front();
        }
        ring.push_back(ProcessHistoryPoint {
            timestamp_ms: wall_timestamp_ms,
            cpu_normalized_pct: result.normalized_pct,
            working_set_bytes,
            private_bytes,
        });

        result
    }

    /// Removes state and history for any process instance no longer present in `live_ids`.
    pub fn prune_exited(&mut self, live_ids: &HashSet<ProcessIdentity>) {
        self.previous.retain(|id, _| live_ids.contains(id));
        self.history.retain(|id, _| live_ids.contains(id));
    }

    /// Returns recorded history points for a process instance.
    pub fn get_history(&self, identity: &ProcessIdentity) -> Vec<ProcessHistoryPoint> {
        self.history
            .get(identity)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_multicore_normalized_and_single_core_cpu_and_handles_pid_reuse() {
        let mut tracker = ProcessCpuTracker::new(8);
        let id1 = ProcessIdentity::new(1000, 111_111);

        // First sample yields 0%
        let r0 = tracker.record_sample(id1, 0, 0, 1000, 500, 10_000, 1_700_000_010_000);
        assert_eq!(r0.normalized_pct, 0.0);

        // 1 second elapsed (= 10_000_000 100ns ticks). Even if wall clock jumps BACKWARD by 1 hour,
        // monotonic interval stays exactly 1000ms -> 2 full cores (200% single / 25% normalized).
        let r1 = tracker.record_sample(
            id1,
            10_000_000,
            10_000_000,
            1000,
            500,
            11_000,
            1_700_000_010_000 - 3_600_000,
        );
        assert!((r1.single_core_pct - 200.0).abs() < 0.01);
        assert!((r1.normalized_pct - 25.0).abs() < 0.01);

        // Same PID reused with a different creation timestamp -> treated as fresh process (0%).
        let id_reused = ProcessIdentity::new(1000, 222_222);
        let r_reused = tracker.record_sample(
            id_reused,
            5_000_000,
            5_000_000,
            1000,
            500,
            12_000,
            1_700_000_012_000,
        );
        assert_eq!(r_reused.normalized_pct, 0.0);
    }
}
