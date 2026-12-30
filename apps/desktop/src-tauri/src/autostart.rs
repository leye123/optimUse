//! Native Windows autostart registry management (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)
//! using documented Win32 Registry APIs (no PowerShell or external scripts).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use optimizer_common::{OptimizerError, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_SZ,
};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "RustSystemOptimizer";

struct OwnedHkey(HKEY);

impl Drop for OwnedHkey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was opened via `RegOpenKeyExW` and is closed once on drop.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Enables or disables GUI launch at current user logon via `HKCU\...\Run`.
pub fn set_user_autostart(enabled: bool) -> Result<()> {
    let subkey_w = to_wide_null(RUN_SUBKEY);
    let value_name_w = to_wide_null(VALUE_NAME);
    let mut raw_key = HKEY::default();

    // SAFETY: Null-terminated wide string and valid output HKEY pointer.
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut raw_key,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(OptimizerError::Win32Error {
            api: "RegOpenKeyExW",
            code: status.0,
            message: format!("Failed opening HKCU Run key (code {})", status.0),
        });
    }
    let key = OwnedHkey(raw_key);

    if enabled {
        let exe = std::env::current_exe().map_err(|e| {
            OptimizerError::ConfigError(format!("Unable to determine executable path: {e}"))
        })?;
        let cmdline = format!("\"{}\" --minimized", exe.display());
        let data_w = to_wide_null(&cmdline);
        // SAFETY: `data_w` is valid UTF-16 with null terminator; byte length is `len * 2`.
        let byte_slice = unsafe {
            core::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2)
        };
        // SAFETY: Valid HKEY with KEY_SET_VALUE and properly aligned UTF-16 REG_SZ payload.
        let set_status = unsafe {
            RegSetValueExW(
                key.0,
                PCWSTR(value_name_w.as_ptr()),
                Some(0),
                REG_SZ,
                Some(byte_slice),
            )
        };
        if set_status != ERROR_SUCCESS {
            return Err(OptimizerError::Win32Error {
                api: "RegSetValueExW",
                code: set_status.0,
                message: format!("Failed setting autostart value (code {})", set_status.0),
            });
        }
    } else {
        // SAFETY: Valid HKEY; ignore ERROR_FILE_NOT_FOUND if already absent.
        let _ = unsafe { RegDeleteValueW(key.0, PCWSTR(value_name_w.as_ptr())) };
    }

    Ok(())
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
