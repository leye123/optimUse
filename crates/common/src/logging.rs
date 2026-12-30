//! Structured logging initialization with daily file rotation and stderr output.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Local;
use parking_lot::Mutex;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::error::Result;

/// Guard kept alive for the lifetime of the process to flush log buffers on drop.
pub struct LogGuard {
    writer: Arc<Mutex<DailyFileState>>,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        let mut state = self.writer.lock();
        if let Some(file) = state.file.as_mut() {
            let _ = file.flush();
        }
    }
}

struct DailyFileState {
    dir: PathBuf,
    prefix: String,
    current_date: String,
    file: Option<File>,
}

impl DailyFileState {
    fn open_for_today(&mut self) -> io::Result<&mut File> {
        let today = Local::now().format("%Y-%m-%d").to_string();
        if self.file.is_none() || self.current_date != today {
            fs::create_dir_all(&self.dir)?;
            let filename = format!("{}-{}.log", self.prefix, today);
            let path = self.dir.join(filename);
            let file = OpenOptions::new().create(true).append(true).open(path)?;
            self.current_date = today;
            self.file = Some(file);
        }
        // Safe because we ensured `self.file` is `Some` right above.
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file handle unavailable"))
    }
}

#[derive(Clone)]
struct DailyFileWriter {
    state: Arc<Mutex<DailyFileState>>,
}

struct LockedWriter {
    state: Arc<Mutex<DailyFileState>>,
}

impl Write for LockedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.state.lock();
        let file = guard.open_for_today()?;
        file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self.state.lock();
        if let Some(file) = guard.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for DailyFileWriter {
    type Writer = LockedWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LockedWriter {
            state: Arc::clone(&self.state),
        }
    }
}

/// Initializes global `tracing` logging for the specified component (`desktop` or `service`).
/// Safe to call multiple times (subsequent calls become no-ops if a global subscriber is already set).
pub fn init_logging(component: &str, log_dir: &Path, level: &str) -> Result<LogGuard> {
    fs::create_dir_all(log_dir)?;

    let state = Arc::new(Mutex::new(DailyFileState {
        dir: log_dir.to_path_buf(),
        prefix: format!("system-optimizer-{component}"),
        current_date: String::new(),
        file: None,
    }));

    let file_writer = DailyFileWriter {
        state: Arc::clone(&state),
    };

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(format!("{level},hyper=warn,wry=warn,tao=warn")));

    let file_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_thread_ids(true)
        .with_writer(file_writer);

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_writer(io::stderr);

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init();

    Ok(LogGuard { writer: state })
}
