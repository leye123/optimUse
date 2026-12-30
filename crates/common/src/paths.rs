//! Standard Windows application directory layout for GUI and Service processes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Result;

/// Application folder name under `%ProgramData%` and `%LocalAppData%`.
pub const APP_DIR_NAME: &str = "RustSystemOptimizer";

/// Environment variable allowing tests or portable deployments to override data root.
pub const DATA_DIR_ENV: &str = "SYSTEM_OPTIMIZER_DATA_DIR";

/// Resolved filesystem paths for config, SQLite database, and log files.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root_dir: PathBuf,
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub database_file: PathBuf,
    pub log_dir: PathBuf,
}

impl AppPaths {
    /// Resolves paths for the Windows background service (machine-wide `%ProgramData%` by default).
    pub fn for_service() -> Self {
        let root = std::env::var_os(DATA_DIR_ENV)
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("ProgramData")
                    .map(|base| PathBuf::from(base).join(APP_DIR_NAME))
            })
            .unwrap_or_else(|| PathBuf::from("C:\\ProgramData").join(APP_DIR_NAME));
        Self::from_root(root)
    }

    /// Resolves paths for the interactive desktop GUI (`%LocalAppData%` by default).
    pub fn for_desktop() -> Self {
        let root = std::env::var_os(DATA_DIR_ENV)
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(|base| PathBuf::from(base).join(APP_DIR_NAME))
            })
            .or_else(|| {
                std::env::var_os("APPDATA")
                    .map(|base| PathBuf::from(base).join(APP_DIR_NAME))
            })
            .unwrap_or_else(|| PathBuf::from(".").join(APP_DIR_NAME));
        Self::from_root(root)
    }

    /// Builds a complete path layout rooted at an explicit directory (useful for tests).
    pub fn from_root(root_dir: impl AsRef<Path>) -> Self {
        let root_dir = root_dir.as_ref().to_path_buf();
        let data_dir = root_dir.join("data");
        let log_dir = root_dir.join("logs");
        let config_file = root_dir.join("config.json");
        let database_file = data_dir.join("optimizer.db");

        Self {
            root_dir,
            config_file,
            data_dir,
            database_file,
            log_dir,
        }
    }

    /// Creates all required directories if they do not exist.
    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(&self.log_dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_expected_subdirectories() {
        let tmp = std::env::temp_dir().join(format!(
            "rso_paths_test_{}",
            std::process::id()
        ));
        let paths = AppPaths::from_root(&tmp);
        paths.ensure_dirs().expect("ensure_dirs should succeed");
        assert!(paths.root_dir.exists());
        assert!(paths.data_dir.exists());
        assert!(paths.log_dir.exists());
        assert_eq!(paths.config_file, tmp.join("config.json"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
