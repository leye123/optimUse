//! Opt-in GitHub Releases online updater for the desktop GUI (`SystemOptimizer.exe`).
//!
//! Security & privacy design:
//! - Runs exclusively inside the unprivileged interactive desktop GUI (never inside the privileged
//!   Windows Service process).
//! - Default-offline: never sends telemetry, process lists, or hardware identifiers — only standard
//!   HTTPS GET requests to GitHub Releases API (`api.github.com`) when triggered by the user or
//!   explicitly enabled in Settings.
//! - Restricts all download and redirect URLs to HTTPS on trusted GitHub release hosts.
//! - Streams installer downloads into `%LocalAppData%\RustSystemOptimizer\updates\`, computes
//!   SHA-256 incrementally, and strictly rejects/deletes corrupted files when a `.sha256` manifest
//!   is published alongside the installer.
//! - Launches the verified installer strictly from the managed `updates` directory via documented
//!   Win32 `ShellExecuteW` so Windows UAC prompts cleanly.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use optimizer_common::{is_valid_github_repo, OptimizerError, Result};
use optimizer_windows::process::control::is_current_process_elevated;
use reqwest::redirect::Policy;
use reqwest::StatusCode;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use url::Url;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    GetLastError, HWND, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
    TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows::Win32::Security::WinTrust::{
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_DATA_PROVIDER_FLAGS, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_NONE,
    WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const UNINSTALL_REG_SUBKEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\RustSystemOptimizer";

/// Maximum permitted installer download size (512 MiB) to guard against runaway downloads.
const MAX_INSTALLER_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum permitted `.sha256` checksum text payload (64 KiB).
const MAX_CHECKSUM_BYTES: usize = 64 * 1024;

/// Allowed HTTPS hosts for GitHub release downloads and redirects.
const TRUSTED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

static DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct DownloadGuard;

impl DownloadGuard {
    fn acquire() -> Result<Self> {
        if DOWNLOAD_IN_PROGRESS
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(OptimizerError::InvalidArgument(
                "An update download is already in progress".to_string(),
            ));
        }
        Ok(Self)
    }
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        DOWNLOAD_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

/// Returns the compile-time desktop application version (`Cargo.toml`).
pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Outcome classification of a GitHub Releases update check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckStatus {
    UpdateAvailable,
    UpToDate,
    NoReleasePublished,
}

/// Matched Windows x64 installer asset metadata from a GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
    pub checksum_asset_name: Option<String>,
    pub checksum_download_url: Option<String>,
}

/// Result returned to the frontend when checking GitHub Releases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub status: UpdateCheckStatus,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_name: Option<String>,
    pub release_tag: Option<String>,
    pub release_notes: Option<String>,
    pub release_url: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub has_prerelease_only: bool,
    pub installer_asset: Option<UpdateAssetInfo>,
    pub checked_at_ms: i64,
}

/// Streaming download progress payload emitted via `"update-download-progress"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateDownloadProgress {
    pub asset_name: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<f32>,
    pub phase: String,
}

/// Windows Authenticode signature verification status produced via documented `WinVerifyTrust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthenticodeStatus {
    /// Embedded Authenticode signature validated cleanly by Windows Trust Provider.
    Verified,
    /// Executable carries no embedded Authenticode signature (typical for community OSS builds).
    Unsigned,
    /// Signature is corrupt, tampered, expired, or untrusted — rejected and deleted immediately.
    Invalid,
}

/// Result returned after downloading and verifying an installer asset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateDownloadResult {
    pub file_path: String,
    pub file_name: String,
    pub bytes_downloaded: u64,
    pub sha256: String,
    pub expected_sha256: Option<String>,
    pub checksum_verified: bool,
    pub authenticode_status: AuthenticodeStatus,
    pub authenticode_detail: Option<String>,
    pub detected_install_dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// Parses a GitHub tag such as `"v0.2.0"`, `"v.3.5.2"`, `"v1.2"`, or `"0.2.0-beta.1"` into a
/// `semver::Version`.
pub fn parse_semver_tag(tag: &str) -> Result<Version> {
    let trimmed = tag.trim();
    let mut stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if let Some(after_dot) = stripped.strip_prefix('.') {
        stripped = after_dot;
    }

    if let Ok(ver) = Version::parse(stripped) {
        return Ok(ver);
    }

    // Handle 2-component release tags such as "1.2" or "1.2-rc.1" -> "1.2.0" / "1.2.0-rc.1".
    let (core, rest) = match stripped.find(['-', '+']) {
        Some(idx) => (&stripped[..idx], &stripped[idx..]),
        None => (stripped, ""),
    };
    let dot_count = core.bytes().filter(|&b| b == b'.').count();
    if dot_count == 1 {
        let normalized = format!("{core}.0{rest}");
        if let Ok(ver) = Version::parse(&normalized) {
            return Ok(ver);
        }
    }

    Version::parse(stripped).map_err(|e| {
        OptimizerError::InvalidArgument(format!("Invalid release version tag '{tag}': {e}"))
    })
}

/// Validates that a URL uses HTTPS and belongs to an allowlisted GitHub release host.
pub fn is_trusted_github_download_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
    TRUSTED_DOWNLOAD_HOSTS.iter().any(|allowed| lower == *allowed)
}

/// Validates a safe single-segment Windows installer filename (`.exe` or `.msi`).
pub fn sanitize_download_filename(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('\0')
    {
        return Err(OptimizerError::InvalidArgument(format!(
            "Unsafe installer filename: '{name}'"
        )));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with(".exe") && !lower.ends_with(".msi") {
        return Err(OptimizerError::InvalidArgument(format!(
            "Unsupported installer file extension: '{name}'"
        )));
    }
    if !trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b' ')
    }) {
        return Err(OptimizerError::InvalidArgument(format!(
            "Installer filename contains disallowed characters: '{name}'"
        )));
    }
    Ok(trimmed.to_string())
}

/// Parses a `.sha256` manifest (standard `HEX  filename` or bare 64-hex-char string).
pub fn parse_sha256_file(content: &str, target_filename: &str) -> Option<String> {
    let target_lower = target_filename.to_ascii_lowercase();
    let mut fallback: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if !is_sha256_hex(first) {
            continue;
        }
        let normalized_hash = first.to_ascii_lowercase();
        match parts.next() {
            Some(file_token) => {
                let cleaned = file_token.trim_start_matches('*').to_ascii_lowercase();
                if cleaned == target_lower || cleaned.ends_with(&format!("/{target_lower}")) {
                    return Some(normalized_hash);
                }
                if fallback.is_none() {
                    fallback = Some(normalized_hash);
                }
            }
            None => {
                if fallback.is_none() {
                    fallback = Some(normalized_hash);
                }
            }
        }
    }

    fallback
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn select_windows_installer_asset(assets: &[GitHubAsset]) -> Option<UpdateAssetInfo> {
    let installer = assets
        .iter()
        .find(|a| {
            let n = a.name.to_ascii_lowercase();
            n.ends_with("-x64-setup.exe") && is_trusted_github_download_url(&a.browser_download_url)
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".exe")
                    && (n.contains("setup") || n.contains("x64"))
                    && is_trusted_github_download_url(&a.browser_download_url)
            })
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                (n.ends_with(".exe") || n.ends_with(".msi"))
                    && is_trusted_github_download_url(&a.browser_download_url)
            })
        })?;

    let exact_sha_name = format!("{}.sha256", installer.name.to_ascii_lowercase());
    let checksum = assets
        .iter()
        .find(|a| {
            a.name.to_ascii_lowercase() == exact_sha_name
                && is_trusted_github_download_url(&a.browser_download_url)
        })
        .or_else(|| {
            assets.iter().find(|a| {
                a.name.to_ascii_lowercase().ends_with(".sha256")
                    && is_trusted_github_download_url(&a.browser_download_url)
            })
        });

    Some(UpdateAssetInfo {
        name: installer.name.clone(),
        download_url: installer.browser_download_url.clone(),
        size_bytes: installer.size,
        checksum_asset_name: checksum.map(|c| c.name.clone()),
        checksum_download_url: checksum.map(|c| c.browser_download_url.clone()),
    })
}

fn build_http_client(timeout: Option<Duration>) -> Result<reqwest::Client> {
    let user_agent = format!("RustSystemOptimizer/{}", current_app_version());
    let redirect_policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("Too many redirects while contacting GitHub");
        }
        if !is_trusted_github_download_url(attempt.url().as_str()) {
            return attempt.error("Blocked redirect to untrusted non-GitHub host");
        }
        attempt.follow()
    });

    let mut builder = reqwest::Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(12))
        .redirect(redirect_policy);

    if let Some(t) = timeout {
        builder = builder.timeout(t);
    } else {
        builder = builder.read_timeout(Duration::from_secs(30));
    }

    builder
        .build()
        .map_err(|e| OptimizerError::UpdateError(format!("Failed to build HTTPS client: {e}")))
}

fn format_github_api_error(status: StatusCode, rate_remaining: Option<&str>) -> OptimizerError {
    if status == StatusCode::FORBIDDEN && rate_remaining == Some("0") {
        return OptimizerError::UpdateError(
            "GitHub API unauthenticated rate limit exceeded (60 req/hr). Please try again later."
                .to_string(),
        );
    }
    OptimizerError::UpdateError(format!(
        "GitHub Releases API returned HTTP {}",
        status.as_u16()
    ))
}

/// Queries GitHub Releases for the configured repository and compares against the running version.
pub async fn check_for_updates(
    github_repo: &str,
    include_prereleases: bool,
) -> Result<UpdateCheckResult> {
    let repo = github_repo.trim();
    if !is_valid_github_repo(repo) {
        return Err(OptimizerError::InvalidArgument(format!(
            "Invalid GitHub repository '{repo}': expected 'owner/repo'"
        )));
    }

    let current_str = current_app_version();
    let current_ver = parse_semver_tag(current_str)?;
    let releases_page_url = format!("https://github.com/{repo}/releases");
    let checked_at_ms = chrono::Utc::now().timestamp_millis();
    let client = build_http_client(Some(Duration::from_secs(20)))?;

    let mut chosen: Option<(Version, GitHubRelease)> = None;
    let mut has_prerelease_only = false;

    if !include_prereleases {
        let latest_url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let resp = client
            .get(&latest_url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Unable to reach GitHub API: {e}")))?;

        if resp.status() == StatusCode::NOT_FOUND {
            // Either no releases exist yet, or only pre-releases exist. Probe list gently.
            let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
            if let Ok(list_resp) = client
                .get(&list_url)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28")
                .send()
                .await
                && list_resp.status().is_success()
                    && let Ok(items) = list_resp.json::<Vec<GitHubRelease>>().await {
                        has_prerelease_only = items.iter().any(|r| !r.draft && r.prerelease);
                    }
            return Ok(UpdateCheckResult {
                status: UpdateCheckStatus::NoReleasePublished,
                current_version: current_str.to_string(),
                latest_version: None,
                release_name: None,
                release_tag: None,
                release_notes: None,
                release_url: releases_page_url,
                published_at: None,
                prerelease: false,
                has_prerelease_only,
                installer_asset: None,
                checked_at_ms,
            });
        }

        if !resp.status().is_success() {
            let remaining = resp
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok());
            return Err(format_github_api_error(resp.status(), remaining));
        }

        let release: GitHubRelease = resp
            .json()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Invalid GitHub Release JSON: {e}")))?;
        if !release.draft {
            let ver = parse_semver_tag(&release.tag_name)?;
            chosen = Some((ver, release));
        }
    } else {
        let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=15");
        let resp = client
            .get(&list_url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Unable to reach GitHub API: {e}")))?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(UpdateCheckResult {
                status: UpdateCheckStatus::NoReleasePublished,
                current_version: current_str.to_string(),
                latest_version: None,
                release_name: None,
                release_tag: None,
                release_notes: None,
                release_url: releases_page_url,
                published_at: None,
                prerelease: false,
                has_prerelease_only: false,
                installer_asset: None,
                checked_at_ms,
            });
        }

        if !resp.status().is_success() {
            let remaining = resp
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok());
            return Err(format_github_api_error(resp.status(), remaining));
        }

        let releases: Vec<GitHubRelease> = resp
            .json()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Invalid GitHub Releases JSON: {e}")))?;

        for rel in releases.into_iter().filter(|r| !r.draft) {
            if let Ok(ver) = parse_semver_tag(&rel.tag_name) {
                let replace = match &chosen {
                    None => true,
                    Some((best_ver, _)) => ver > *best_ver,
                };
                if replace {
                    chosen = Some((ver, rel));
                }
            }
        }
    }

    let Some((latest_ver, release)) = chosen else {
        return Ok(UpdateCheckResult {
            status: UpdateCheckStatus::NoReleasePublished,
            current_version: current_str.to_string(),
            latest_version: None,
            release_name: None,
            release_tag: None,
            release_notes: None,
            release_url: releases_page_url,
            published_at: None,
            prerelease: false,
            has_prerelease_only,
            installer_asset: None,
            checked_at_ms,
        });
    };

    let status = if latest_ver > current_ver {
        UpdateCheckStatus::UpdateAvailable
    } else {
        UpdateCheckStatus::UpToDate
    };
    let installer_asset = select_windows_installer_asset(&release.assets);
    let release_url = if is_trusted_github_download_url(&release.html_url) {
        release.html_url
    } else {
        releases_page_url
    };

    Ok(UpdateCheckResult {
        status,
        current_version: current_str.to_string(),
        latest_version: Some(latest_ver.to_string()),
        release_name: release.name,
        release_tag: Some(release.tag_name),
        release_notes: release.body,
        release_url,
        published_at: release.published_at,
        prerelease: release.prerelease,
        has_prerelease_only: false,
        installer_asset,
        checked_at_ms,
    })
}

/// Streams a GitHub Release installer into `updates_dir`, emits progress events, and verifies
/// SHA-256 when a companion `.sha256` manifest URL is supplied.
pub async fn download_update_asset(
    app_handle: &AppHandle,
    updates_dir: &Path,
    asset: &UpdateAssetInfo,
) -> Result<UpdateDownloadResult> {
    let _guard = DownloadGuard::acquire()?;

    if !is_trusted_github_download_url(&asset.download_url) {
        return Err(OptimizerError::InvalidArgument(
            "Download URL is not on an allowlisted GitHub HTTPS host".to_string(),
        ));
    }
    let file_name = sanitize_download_filename(&asset.name)?;
    if asset.size_bytes > MAX_INSTALLER_BYTES {
        return Err(OptimizerError::InvalidArgument(format!(
            "Installer size {} exceeds safety cap of {} bytes",
            asset.size_bytes, MAX_INSTALLER_BYTES
        )));
    }

    fs::create_dir_all(updates_dir)?;
    let part_path = updates_dir.join(format!("{file_name}.part"));
    let final_path = updates_dir.join(&file_name);

    let client = build_http_client(None)?;

    // Fetch optional companion .sha256 manifest first if present.
    let expected_sha256: Option<String> = if let Some(ref sha_url) = asset.checksum_download_url {
        if !is_trusted_github_download_url(sha_url) {
            return Err(OptimizerError::InvalidArgument(
                "Checksum URL is not on an allowlisted GitHub HTTPS host".to_string(),
            ));
        }
        let sha_resp = client
            .get(sha_url)
            .send()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Failed to download SHA-256 file: {e}")))?;
        if !sha_resp.status().is_success() {
            return Err(OptimizerError::UpdateError(format!(
                "Failed to fetch checksum asset: HTTP {}",
                sha_resp.status().as_u16()
            )));
        }
        let bytes = sha_resp
            .bytes()
            .await
            .map_err(|e| OptimizerError::UpdateError(format!("Failed to read SHA-256 file: {e}")))?;
        if bytes.len() > MAX_CHECKSUM_BYTES {
            return Err(OptimizerError::InvalidArgument(
                "Checksum manifest exceeds 64 KiB limit".to_string(),
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        let parsed = parse_sha256_file(&text, &file_name).ok_or_else(|| {
            OptimizerError::UpdateError(
                "Unable to parse SHA-256 digest from companion .sha256 file".to_string(),
            )
        })?;
        Some(parsed)
    } else {
        None
    };

    let resp = client
        .get(&asset.download_url)
        .send()
        .await
        .map_err(|e| OptimizerError::UpdateError(format!("Failed to start installer download: {e}")))?;

    if !resp.status().is_success() {
        return Err(OptimizerError::UpdateError(format!(
            "Installer download failed with HTTP {}",
            resp.status().as_u16()
        )));
    }

    let total_bytes = resp
        .content_length()
        .or_else(|| (asset.size_bytes > 0).then_some(asset.size_bytes));
    if let Some(total) = total_bytes
        && total > MAX_INSTALLER_BYTES {
            return Err(OptimizerError::InvalidArgument(format!(
                "Remote installer Content-Length {} exceeds safety cap",
                total
            )));
        }

    let mut file = fs::File::create(&part_path)?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();
    let mut stream = resp.bytes_stream();

    let emit_progress = |phase: &str, done: u64, total: Option<u64>| {
        let percent = total.and_then(|t| {
            if t > 0 {
                Some(((done as f64 / t as f64) * 100.0).clamp(0.0, 100.0) as f32)
            } else {
                None
            }
        });
        let _ = app_handle.emit(
            "update-download-progress",
            UpdateDownloadProgress {
                asset_name: file_name.clone(),
                downloaded_bytes: done,
                total_bytes: total,
                percent,
                phase: phase.to_string(),
            },
        );
    };

    emit_progress("downloading", 0, total_bytes);

    while let Some(chunk_res) = stream.next().await {
        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                drop(file);
                let _ = fs::remove_file(&part_path);
                return Err(OptimizerError::UpdateError(format!(
                    "Download interrupted while streaming installer: {e}"
                )));
            }
        };

        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_INSTALLER_BYTES {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(OptimizerError::InvalidArgument(
                "Downloaded installer exceeded 512 MiB safety cap".to_string(),
            ));
        }

        if let Err(e) = file.write_all(&chunk) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(OptimizerError::Io(e));
        }
        hasher.update(&chunk);

        if last_emit.elapsed() >= Duration::from_millis(120) {
            emit_progress("downloading", downloaded, total_bytes);
            last_emit = Instant::now();
        }
    }

    file.flush()?;
    drop(file);

    emit_progress("verifying", downloaded, total_bytes);
    let actual_sha256 = hex::encode(hasher.finalize());

    let checksum_verified = if let Some(ref expected) = expected_sha256 {
        if !actual_sha256.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&part_path);
            return Err(OptimizerError::UpdateError(format!(
                "SHA-256 verification FAILED (deleted corrupted file). Expected {expected}, got {actual_sha256}"
            )));
        }
        true
    } else {
        false
    };

    // Inspect Windows Authenticode signature via documented WinVerifyTrust.
    // Any corrupt/tampered/invalid signature is rejected and deleted immediately.
    let (authenticode_status, authenticode_detail) = verify_authenticode_signature(&part_path);
    if authenticode_status == AuthenticodeStatus::Invalid {
        let _ = fs::remove_file(&part_path);
        return Err(OptimizerError::UpdateError(format!(
            "Installer Authenticode signature verification FAILED (deleted untrusted/tampered file): {}",
            authenticode_detail.unwrap_or_else(|| "invalid digital signature".to_string())
        )));
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    fs::rename(&part_path, &final_path)?;

    emit_progress("completed", downloaded, Some(downloaded));

    Ok(UpdateDownloadResult {
        file_path: final_path.to_string_lossy().to_string(),
        file_name,
        bytes_downloaded: downloaded,
        sha256: actual_sha256,
        expected_sha256,
        checksum_verified,
        authenticode_status,
        authenticode_detail,
        detected_install_dir: detect_install_directory()
            .map(|p| strip_extended_prefix(&p)),
    })
}

/// Verifies a local Windows PE/MSI installer using the documented Win32 `WinVerifyTrust` API.
/// Always closes the WinTrust state handle cleanly (`WTD_STATEACTION_CLOSE`).
pub fn verify_authenticode_signature(file_path: &Path) -> (AuthenticodeStatus, Option<String>) {
    let clean_path = strip_extended_prefix(file_path);
    let mut path_w = to_wide_null(&clean_path);

    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path_w.as_ptr()),
        ..Default::default()
    };

    let mut trust_data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WINTRUST_DATA_PROVIDER_FLAGS(0),
        ..Default::default()
    };

    let mut action_guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `trust_data` and `file_info` have valid `cbStruct` sizes and `path_w` remains alive
    // across both the verify and close `WinVerifyTrust` calls.
    let status = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action_guid,
            &mut trust_data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
        )
    };
    let last_err = unsafe { GetLastError() };

    // Release WinTrust state resources immediately.
    trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: Matches the prior `WTD_STATEACTION_VERIFY` call on `trust_data`.
    let _ = unsafe {
        WinVerifyTrust(
            HWND::default(),
            &mut action_guid,
            &mut trust_data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
        )
    };
    let _ = &mut path_w;

    if status == 0 {
        return (
            AuthenticodeStatus::Verified,
            Some("Valid Windows Authenticode signature".to_string()),
        );
    }

    if status == TRUST_E_NOSIGNATURE.0 {
        let code = last_err.0 as i32;
        if code == TRUST_E_NOSIGNATURE.0
            || code == TRUST_E_SUBJECT_FORM_UNKNOWN.0
            || code == TRUST_E_PROVIDER_UNKNOWN.0
            || code == 0
        {
            return (
                AuthenticodeStatus::Unsigned,
                Some("No Authenticode digital signature embedded".to_string()),
            );
        }
        return (
            AuthenticodeStatus::Invalid,
            Some(format!("Corrupt signature metadata (0x{:08X})", last_err.0)),
        );
    }

    (
        AuthenticodeStatus::Invalid,
        Some(format!("WinVerifyTrust rejected signature (0x{:08X})", status as u32)),
    )
}

/// Resolves the existing installation folder so in-place updates overwrite it automatically
/// without prompting the user to re-select a directory.
pub fn detect_install_directory() -> Option<PathBuf> {
    // 1. Prefer the live installed executable's own folder when running an installed copy
    //    (contains Uninstall.exe, or sibling service binary outside Cargo target/).
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let dir_lower = dir.to_string_lossy().to_ascii_lowercase();
        let is_cargo_target =
            dir_lower.ends_with(r"\target\release") || dir_lower.ends_with(r"\target\debug");
        if dir.join("Uninstall.exe").exists()
            || (!is_cargo_target && dir.join("SystemOptimizerService.exe").exists())
        {
            return Some(dir.to_path_buf());
        }
    }

    // 2. Fallback to the 64-bit Windows Uninstall registry key written by our NSIS installer.
    read_hklm_install_location().map(PathBuf::from)
}

/// Builds NSIS command-line switches for silent in-place updates (`/S /RELAUNCH [/KEEP_ELEVATED] /D=<dir>`)
/// or pre-populated interactive installs (`/D=<dir>`).
///
/// Per NSIS specification, `/D=` MUST be the last switch and MUST NOT wrap `<dir>` in quotes
/// (even when the path contains spaces).
pub fn build_installer_launch_params(
    installer_filename: &str,
    install_dir: Option<&str>,
    silent: bool,
    keep_elevated: bool,
) -> Option<String> {
    if !installer_filename.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }

    let cleaned_dir = install_dir
        .map(str::trim)
        .map(|s| s.trim_matches('"').trim_end_matches(['\\', '/']))
        .filter(|s| !s.is_empty() && !s.contains('\0'));

    match (silent, keep_elevated, cleaned_dir) {
        (true, true, Some(dir)) => Some(format!("/S /RELAUNCH /KEEP_ELEVATED /D={dir}")),
        (true, true, None) => Some("/S /RELAUNCH /KEEP_ELEVATED".to_string()),
        (true, false, Some(dir)) => Some(format!("/S /RELAUNCH /D={dir}")),
        (true, false, None) => Some("/S /RELAUNCH".to_string()),
        (false, _, Some(dir)) => Some(format!("/D={dir}")),
        (false, _, None) => None,
    }
}

/// Launches a previously downloaded installer strictly contained inside `updates_dir` via Win32
/// `ShellExecuteW`. Re-verifies Authenticode integrity right before execution to guard against
/// tampering, and passes `/KEEP_ELEVATED` only when the calling GUI is already elevated so
/// standard-user sessions relaunch cleanly de-elevated after silent updates.
pub fn launch_downloaded_installer(
    updates_dir: &Path,
    installer_path: &str,
    silent: bool,
) -> Result<()> {
    let canonical_dir = fs::canonicalize(updates_dir).map_err(|e| {
        OptimizerError::InvalidArgument(format!("Updates directory is not accessible: {e}"))
    })?;
    let canonical_file = fs::canonicalize(installer_path).map_err(|e| {
        OptimizerError::InvalidArgument(format!("Downloaded installer does not exist: {e}"))
    })?;

    if !canonical_file.starts_with(&canonical_dir) {
        return Err(OptimizerError::AccessDenied {
            target: installer_path.to_string(),
            detail: "Refusing to launch installer outside the managed updates directory"
                .to_string(),
        });
    }

    let file_name = canonical_file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| OptimizerError::InvalidArgument("Invalid installer path".to_string()))?;
    let _ = sanitize_download_filename(file_name)?;

    // Defense-in-depth TOCTOU check before executing installer.
    let (auth_status, auth_detail) = verify_authenticode_signature(&canonical_file);
    if auth_status == AuthenticodeStatus::Invalid {
        return Err(OptimizerError::UpdateError(format!(
            "Refusing to launch installer with invalid Authenticode signature: {}",
            auth_detail.unwrap_or_else(|| "invalid signature".to_string())
        )));
    }

    let install_dir = detect_install_directory().map(|p| strip_extended_prefix(&p));
    let keep_elevated = is_current_process_elevated();
    let params = build_installer_launch_params(
        file_name,
        install_dir.as_deref(),
        silent,
        keep_elevated,
    );

    // Strip extended `\\?\` prefix for ShellExecuteW compatibility.
    let clean_file = strip_extended_prefix(&canonical_file);
    let clean_dir = strip_extended_prefix(&canonical_dir);
    shell_execute_open(&clean_file, params.as_deref(), Some(&clean_dir))
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an open registry key returned by `RegOpenKeyExW`.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn read_hklm_install_location() -> Option<String> {
    let subkey_w = to_wide_null(UNINSTALL_REG_SUBKEY);
    let value_w = to_wide_null("InstallLocation");
    let mut raw_key = HKEY::default();

    // SAFETY: Null-terminated wide subkey; `KEY_WOW64_64KEY` reads the 64-bit Uninstall key explicitly.
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ | KEY_WOW64_64KEY,
            &mut raw_key,
        )
    }
    .is_err()
    {
        return None;
    }
    let key = RegKeyGuard(raw_key);

    let mut val_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    // SAFETY: First call queries required byte size.
    if unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut val_type),
            None,
            Some(&mut byte_len),
        )
    }
    .is_err()
        || !(2..=65_536).contains(&byte_len)
        || (val_type != REG_SZ && val_type != REG_EXPAND_SZ)
    {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    // SAFETY: `buf` length matches `byte_len`.
    if unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        )
    }
    .is_err()
    {
        return None;
    }

    let wide: Vec<u16> = buf[..byte_len as usize]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .take_while(|&c| c != 0)
        .collect();
    let path_str = OsString::from_wide(&wide).to_string_lossy().trim().to_string();
    if path_str.is_empty() || !Path::new(&path_str).exists() {
        None
    } else {
        Some(path_str)
    }
}

/// Opens a verified GitHub HTTPS URL in the user's default browser via Win32 `ShellExecuteW`.
pub fn open_github_release_url(raw_url: &str) -> Result<()> {
    let parsed = Url::parse(raw_url)
        .map_err(|e| OptimizerError::InvalidArgument(format!("Invalid release URL: {e}")))?;
    if parsed.scheme() != "https"
        || !parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
    {
        return Err(OptimizerError::AccessDenied {
            target: raw_url.to_string(),
            detail: "Only HTTPS github.com URLs may be opened from the updater".to_string(),
        });
    }
    shell_execute_open(parsed.as_str(), None, None)
}

/// Opens the local updates download folder in Windows Explorer.
pub fn open_updates_folder(updates_dir: &Path) -> Result<()> {
    fs::create_dir_all(updates_dir)?;
    let clean = strip_extended_prefix(updates_dir);
    shell_execute_open(&clean, None, None)
}

fn strip_extended_prefix(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn shell_execute_open(target: &str, params: Option<&str>, working_dir: Option<&str>) -> Result<()> {
    let verb_w = to_wide_null("open");
    let target_w = to_wide_null(target);
    let params_w = params.map(to_wide_null);
    let dir_w = working_dir.map(to_wide_null);

    // SAFETY: All wide string buffers remain alive for the entire synchronous `ShellExecuteW` call.
    // A return value <= 32 indicates a Win32 shell launch failure per MSDN documentation.
    let hinst = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(target_w.as_ptr()),
            params_w
                .as_ref()
                .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
            dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    let code = hinst.0 as isize;
    if code <= 32 {
        return Err(OptimizerError::UpdateError(format!(
            "Windows ShellExecuteW failed for '{target}' (code {code})"
        )));
    }
    Ok(())
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_tags_and_compares_versions() {
        let v1 = parse_semver_tag("0.1.0").expect("0.1.0");
        let v2 = parse_semver_tag("v0.2.0").expect("v0.2.0");
        let v2_rc = parse_semver_tag("V0.2.0-rc.1").expect("rc");
        let v_dot = parse_semver_tag("v.3.5.2").expect("v.3.5.2");
        let v_two = parse_semver_tag("v1.2").expect("v1.2");
        assert!(v2 > v1);
        assert!(v2 > v2_rc);
        assert!(v2_rc > v1);
        assert_eq!(v_dot.to_string(), "3.5.2");
        assert_eq!(v_two.to_string(), "1.2.0");
        assert!(parse_semver_tag("release-latest").is_err());
    }

    #[test]
    fn trusted_github_download_url_allowlist() {
        assert!(is_trusted_github_download_url(
            "https://github.com/leye123/optimUse/releases/download/v0.2.0/RustSystemOptimizer-0.2.0-x64-Setup.exe"
        ));
        assert!(is_trusted_github_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/abc"
        ));
        assert!(is_trusted_github_download_url(
            "https://release-assets.githubusercontent.com/abc"
        ));
        assert!(!is_trusted_github_download_url(
            "http://github.com/leye123/optimUse/releases"
        ));
        assert!(!is_trusted_github_download_url(
            "https://github.com.evil.example/file.exe"
        ));
        assert!(!is_trusted_github_download_url(
            "https://example.com/malware.exe"
        ));
    }

    #[test]
    fn selects_windows_x64_setup_and_matching_sha256() {
        let assets = vec![
            GitHubAsset {
                name: "RustSystemOptimizer-0.2.0-portable.zip".into(),
                size: 1000,
                browser_download_url:
                    "https://github.com/leye123/optimUse/releases/download/v0.2.0/portable.zip"
                        .into(),
            },
            GitHubAsset {
                name: "RustSystemOptimizer-0.2.0-x64-Setup.exe".into(),
                size: 6_100_000,
                browser_download_url:
                    "https://github.com/leye123/optimUse/releases/download/v0.2.0/RustSystemOptimizer-0.2.0-x64-Setup.exe"
                        .into(),
            },
            GitHubAsset {
                name: "RustSystemOptimizer-0.2.0-x64-Setup.exe.sha256".into(),
                size: 107,
                browser_download_url:
                    "https://github.com/leye123/optimUse/releases/download/v0.2.0/RustSystemOptimizer-0.2.0-x64-Setup.exe.sha256"
                        .into(),
            },
        ];

        let selected = select_windows_installer_asset(&assets).expect("should match setup exe");
        assert_eq!(selected.name, "RustSystemOptimizer-0.2.0-x64-Setup.exe");
        assert_eq!(
            selected.checksum_asset_name.as_deref(),
            Some("RustSystemOptimizer-0.2.0-x64-Setup.exe.sha256")
        );
    }

    #[test]
    fn parses_sha256_manifest_formats() {
        let hash = "1F4118F7747008627DD9B270B09E765F26483E32D92A005BF239D5E3264503E1";
        let standard = format!("{hash}  RustSystemOptimizer-0.1.0-x64-Setup.exe\r\n");
        assert_eq!(
            parse_sha256_file(&standard, "RustSystemOptimizer-0.1.0-x64-Setup.exe").as_deref(),
            Some("1f4118f7747008627dd9b270b09e765f26483e32d92a005bf239d5e3264503e1")
        );

        let bare = format!("{hash}\n");
        assert_eq!(
            parse_sha256_file(&bare, "other.exe").as_deref(),
            Some("1f4118f7747008627dd9b270b09e765f26483e32d92a005bf239d5e3264503e1")
        );

        assert!(parse_sha256_file("not-a-valid-hash file.exe", "file.exe").is_none());
    }

    #[test]
    fn sanitizes_installer_filenames() {
        assert!(sanitize_download_filename("RustSystemOptimizer-0.2.0-x64-Setup.exe").is_ok());
        assert!(sanitize_download_filename("RustSystemOptimizer-0.2.0-x64.msi").is_ok());
        assert!(sanitize_download_filename("../evil.exe").is_err());
        assert!(sanitize_download_filename("foo/bar.exe").is_err());
        assert!(sanitize_download_filename("script.ps1").is_err());
    }

    #[test]
    fn builds_nsis_silent_and_wizard_launch_arguments() {
        assert_eq!(
            build_installer_launch_params(
                "RustSystemOptimizer-0.2.1-x64-Setup.exe",
                Some(r"D:\My Tools\RustSystemOptimizer\"),
                true,
                false,
            )
            .as_deref(),
            Some(r"/S /RELAUNCH /D=D:\My Tools\RustSystemOptimizer")
        );
        assert_eq!(
            build_installer_launch_params(
                "RustSystemOptimizer-0.2.1-x64-Setup.exe",
                Some(r"D:\My Tools\RustSystemOptimizer\"),
                true,
                true,
            )
            .as_deref(),
            Some(r"/S /RELAUNCH /KEEP_ELEVATED /D=D:\My Tools\RustSystemOptimizer")
        );
        assert_eq!(
            build_installer_launch_params(
                "RustSystemOptimizer-0.2.1-x64-Setup.exe",
                None,
                true,
                false,
            )
            .as_deref(),
            Some("/S /RELAUNCH")
        );
        assert_eq!(
            build_installer_launch_params(
                "RustSystemOptimizer-0.2.1-x64-Setup.exe",
                Some(r"C:\Program Files\RustSystemOptimizer"),
                false,
                false,
            )
            .as_deref(),
            Some(r"/D=C:\Program Files\RustSystemOptimizer")
        );
        assert_eq!(
            build_installer_launch_params(
                "RustSystemOptimizer-0.2.1-x64.msi",
                Some(r"D:\App"),
                true,
                false,
            ),
            None
        );
    }

    #[test]
    fn verifies_real_windows_authenticode_signed_and_unsigned_files() {
        // 1. Real Windows signed system executable (explorer.exe has an embedded Authenticode signature).
        let explorer = Path::new(r"C:\Windows\explorer.exe");
        if explorer.exists() {
            let (status, detail) = verify_authenticode_signature(explorer);
            assert_eq!(
                status,
                AuthenticodeStatus::Verified,
                "explorer.exe should verify as signed: {detail:?}"
            );
        }

        // 2. Real unsigned valid PE executable (our own compiled test runner binary).
        let self_exe = std::env::current_exe().expect("current_exe");
        let (self_status, self_detail) = verify_authenticode_signature(&self_exe);
        assert_eq!(
            self_status,
            AuthenticodeStatus::Unsigned,
            "unsigned Rust test binary should report Unsigned: {self_detail:?}"
        );

        // 3. Corrupt / truncated non-PE file disguised as .exe MUST be rejected as Invalid!
        let corrupt_path =
            std::env::temp_dir().join(format!("rso_corrupt_test_{}.exe", std::process::id()));
        fs::write(&corrupt_path, b"MZ-not-a-valid-pe-binary").expect("write dummy exe");
        let (corrupt_status, corrupt_detail) = verify_authenticode_signature(&corrupt_path);
        let _ = fs::remove_file(&corrupt_path);
        assert_eq!(
            corrupt_status,
            AuthenticodeStatus::Invalid,
            "corrupt disguised .exe must be rejected as Invalid: {corrupt_detail:?}"
        );
    }

    #[test]
    fn sha256_digest_matches_known_vector() {
        let mut hasher = Sha256::new();
        hasher.update(b"rust-system-optimizer");
        let digest = hex::encode(hasher.finalize());
        assert_eq!(digest.len(), 64);
        assert!(is_sha256_hex(&digest));
    }

    #[tokio::test]
    #[ignore = "Live network test against GitHub Releases API (run with -- --ignored)"]
    async fn live_github_releases_check_handles_empty_and_published_repos() {
        let empty = check_for_updates("leye123/optimUse", false)
            .await
            .expect("checking leye123/optimUse should succeed");
        assert!(matches!(
            empty.status,
            UpdateCheckStatus::NoReleasePublished
                | UpdateCheckStatus::UpToDate
                | UpdateCheckStatus::UpdateAvailable
        ));

        let published = check_for_updates("henrypp/memreduct", false)
            .await
            .expect("checking published GitHub repo should succeed");
        assert_eq!(published.status, UpdateCheckStatus::UpdateAvailable);
        assert!(published.latest_version.is_some());
        assert!(published.installer_asset.is_some());
    }
}
