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
        repo.insert_telemetry_batch(
            &drained.system,
            &drained.memory,
            &drained.process,
            &drained.logs,
        )?;
        Ok(total)
    }
}
