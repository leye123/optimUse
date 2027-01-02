//! Structured logging initialization with daily file rotation, dynamic `EnvFilter` hot-reload,
//! old log-file retention cleanup, and stderr output.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use chrono::{Local, NaiveDate};
use parking_lot::Mutex;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::reload;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::error::Result;

static FILTER_RELOAD_HANDLE: OnceLock<reload::Handle<EnvFilter, tracing_subscriber::Registry>> =
    OnceLock::new();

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

fn build_env_filter(level: &str) -> EnvFilter {
    let normalized = match level.trim().to_ascii_lowercase().as_str() {
        "error" => "error",
        "warn" => "warn",
        "debug" => "debug",
        "trace" => "trace",
        _ => "info",
    };
    EnvFilter::new(format!("{normalized},hyper=warn,wry=warn,tao=warn"))
}

/// Initializes global `tracing` logging for the specified component (`desktop` or `service`),
/// supporting runtime `log_level` hot-reload via [`update_log_level`].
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

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| build_env_filter(level));
    let (filter_layer, reload_handle) = reload::Layer::new(filter);

    let file_layer = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_target(true)
        .with_thread_ids(true)
        .with_writer(file_writer);

    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_target(true)
        .with_writer(io::stderr);

    if tracing_subscriber::registry()
        .with(filter_layer)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .is_ok()
    {
        let _ = FILTER_RELOAD_HANDLE.set(reload_handle);
    }

    Ok(LogGuard { writer: state })
}

/// Dynamically updates the active `tracing` log level without restarting the service or desktop GUI.
/// Returns `true` if the live subscriber filter was updated.
pub fn update_log_level(level: &str) -> bool {
    let Some(handle) = FILTER_RELOAD_HANDLE.get() else {
        return false;
    };
    let next_filter = build_env_filter(level);
    match handle.reload(next_filter) {
        Ok(()) => {
            tracing::info!(log_level = level, "Dynamically reloaded runtime log level");
            true
        }
        Err(err) => {
            tracing::warn!(error = %err, log_level = level, "Failed to reload runtime log level");
            false
        }
    }
}

/// Installs a global panic hook that records panic payloads, source locations, and backtraces
/// into the active `tracing` log file before the process terminates (critical for Session 0 services).
pub fn install_panic_hook(component: &'static str) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_string();
        let bt = std::backtrace::Backtrace::force_capture();
        tracing::error!(
            component,
            thread = %thread_name,
            location = %location,
            payload = %payload,
            backtrace = %bt,
            "Unhandled panic intercepted"
        );
        default_hook(info);
    }));
}

/// Deletes rotated `system-optimizer-*.log` files in `log_dir` older than `retention_days`,
/// always preserving today's active log file.
pub fn cleanup_old_log_files(log_dir: &Path, retention_days: u32) -> usize {
    let Ok(entries) = fs::read_dir(log_dir) else {
        return 0;
    };
    let keep_days = i64::from(retention_days.max(1));
    let today = Local::now().date_naive();
    let cutoff_system_time = SystemTime::now()
        .checked_sub(Duration::from_secs(retention_days.max(1) as u64 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("system-optimizer-") || !name.ends_with(".log") {
            continue;
        }

        let is_expired = if let Some(file_date) = parse_log_filename_date(name) {
            if file_date >= today {
                false
            } else {
                today.signed_duration_since(file_date).num_days() > keep_days
            }
        } else {
            entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .is_some_and(|mtime| mtime < cutoff_system_time)
        };

        if is_expired && fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn parse_log_filename_date(filename: &str) -> Option<NaiveDate> {
    let stem = filename.strip_suffix(".log")?;
    if stem.len() < 10 {
        return None;
    }
    let date_part = &stem[stem.len() - 10..];
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_old_log_files_prunes_expired_and_keeps_recent_and_unrelated() {
        let dir = std::env::temp_dir().join(format!("rso_log_prune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");

        let today = Local::now().date_naive();
        let old_date = today - chrono::Duration::days(30);
        let recent_date = today - chrono::Duration::days(2);

        let old_file = dir.join(format!(
            "system-optimizer-service-{}.log",
            old_date.format("%Y-%m-%d")
        ));
        let recent_file = dir.join(format!(
            "system-optimizer-service-{}.log",
            recent_date.format("%Y-%m-%d")
        ));
        let today_file = dir.join(format!(
            "system-optimizer-desktop-{}.log",
            today.format("%Y-%m-%d")
        ));
        let unrelated = dir.join("other-app-2020-01-01.log");

        for p in [&old_file, &recent_file, &today_file, &unrelated] {
            fs::write(p, b"sample").expect("write");
        }

        let removed = cleanup_old_log_files(&dir, 7);
        assert_eq!(removed, 1);
        assert!(!old_file.exists());
        assert!(recent_file.exists());
        assert!(today_file.exists());
        assert!(unrelated.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
