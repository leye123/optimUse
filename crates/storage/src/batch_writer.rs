//! Buffered batch collector avoiding per-second single-row SQLite transaction spam.

use optimizer_core::{MemoryHistoryPoint, OperationLogEntry, SystemHistoryPoint};
use parking_lot::Mutex;

use crate::repository::StorageRepository;
use optimizer_common::Result;

/// One sampled per-process row queued for batched SQLite insertion.
#[derive(Debug, Clone)]
pub struct ProcessHistoryRow {
    pub timestamp_ms: i64,
    pub pid: u32,
    pub process_name: String,
    pub cpu_normalized_pct: f32,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
}

#[derive(Default)]
struct BufferInner {
    system: Vec<SystemHistoryPoint>,
    memory: Vec<MemoryHistoryPoint>,
    process: Vec<ProcessHistoryRow>,
    logs: Vec<OperationLogEntry>,
}

/// Thread-safe accumulator that flushes queued telemetry and logs in a single SQLite transaction.
pub struct HistoryBatchBuffer {
    flush_threshold: usize,
    inner: Mutex<BufferInner>,
}

const MAX_RETAINED_TELEMETRY_ON_ERROR: usize = 1000;
const MAX_RETAINED_LOGS_ON_ERROR: usize = 2000;

/// Atomically drains all queued telemetry and audit rows into SQLite inside one transaction.
/// On transient SQLite failure (e.g. `SQLITE_BUSY`), drained rows are re-queued up to bounded
/// safety caps (preserving newest entries) rather than being permanently dropped.
impl HistoryBatchBuffer {
    pub fn new(flush_threshold: usize) -> Self {
        Self {
            flush_threshold: flush_threshold.max(10),
            inner: Mutex::new(BufferInner::default()),
        }
    }

    pub fn push_system(&self, point: SystemHistoryPoint) {
        self.inner.lock().system.push(point);
    }

    pub fn push_memory(&self, point: MemoryHistoryPoint) {
        self.inner.lock().memory.push(point);
    }

    pub fn push_process(&self, row: ProcessHistoryRow) {
        self.inner.lock().process.push(row);
    }

    pub fn push_log(&self, entry: OperationLogEntry) {
        self.inner.lock().logs.push(entry);
    }

    /// Returns total buffered rows awaiting flush.
    pub fn pending_count(&self) -> usize {
        let g = self.inner.lock();
        g.system.len() + g.memory.len() + g.process.len() + g.logs.len()
    }

    /// Flushes only if queued records reached `flush_threshold`.
    pub fn flush_if_needed(&self, repo: &StorageRepository) -> Result<usize> {
        if self.pending_count() >= self.flush_threshold {
            self.flush(repo)
        } else {
            Ok(0)
        }
    }

    /// Atomically drains all queued telemetry and audit rows into SQLite inside one transaction.
    pub fn flush(&self, repo: &StorageRepository) -> Result<usize> {
        let drained = {
            let mut g = self.inner.lock();
            if g.system.is_empty()
                && g.memory.is_empty()
                && g.process.is_empty()
                && g.logs.is_empty()
            {
                return Ok(0);
            }
            BufferInner {
                system: std::mem::take(&mut g.system),
                memory: std::mem::take(&mut g.memory),
                process: std::mem::take(&mut g.process),
                logs: std::mem::take(&mut g.logs),
            }
        };

        let total =
            drained.system.len() + drained.memory.len() + drained.process.len() + drained.logs.len();
        if let Err(err) = repo.insert_telemetry_batch(
            &drained.system,
            &drained.memory,
            &drained.process,
            &drained.logs,
        ) {
            self.requeue_after_error(drained);
            return Err(err);
        }
        Ok(total)
    }

    fn requeue_after_error(&self, failed: BufferInner) {
        let mut g = self.inner.lock();
        prepend_bounded(failed.system, &mut g.system, MAX_RETAINED_TELEMETRY_ON_ERROR);
        prepend_bounded(failed.memory, &mut g.memory, MAX_RETAINED_TELEMETRY_ON_ERROR);
        prepend_bounded(failed.process, &mut g.process, MAX_RETAINED_TELEMETRY_ON_ERROR);
        prepend_bounded(failed.logs, &mut g.logs, MAX_RETAINED_LOGS_ON_ERROR);
    }
}

fn prepend_bounded<T>(mut older: Vec<T>, newer: &mut Vec<T>, max_len: usize) {
    older.append(newer);
    if older.len() > max_len {
        let drop_count = older.len() - max_len;
        older.drain(..drop_count);
    }
    *newer = older;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requeue_preserves_order_and_enforces_upper_bound() {
        let buf = HistoryBatchBuffer::new(10);
        let mut failed = BufferInner::default();
        for i in 0..10 {
            let mut log = OperationLogEntry::new("test", format!("old_{i}"), "tester");
            log.id = i;
            failed.logs.push(log);
        }
        let mut newest = OperationLogEntry::new("test", "newest", "tester");
        newest.id = 99;
        buf.push_log(newest);

        buf.requeue_after_error(failed);
        assert_eq!(buf.pending_count(), 11);
        let g = buf.inner.lock();
        assert_eq!(g.logs.first().map(|l| l.id), Some(0));
        assert_eq!(g.logs.last().map(|l| l.id), Some(99));
        drop(g);

        // Verify cap drops oldest entries while preserving newest
        let mut big = Vec::new();
        for i in 0..25 {
            big.push(i);
        }
        let mut tail = vec![100, 101];
        prepend_bounded(big, &mut tail, 5);
        assert_eq!(tail, vec![22, 23, 24, 100, 101]);
    }
}
