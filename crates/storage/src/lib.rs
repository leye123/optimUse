//! SQLite persistence layer with versioned schema migrations, batched history writes,
//! configurable retention pruning, and JSON export.

pub mod batch_writer;
pub mod migrations;
pub mod repository;

pub use batch_writer::{HistoryBatchBuffer, ProcessHistoryRow};
pub use repository::{format_logs_csv, ExportPayload, StorageRepository};
