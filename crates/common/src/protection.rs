//! Critical and protected Windows process safety guards.
//!
//! Enforces strict safety invariants:
//! - Never auto-terminate or interfere with kernel, session, security, or anti-malware processes.
//! - Never throttle or terminate the Rust System Optimizer service itself.
//! - Never bypass Protected Process Light (PPL) or security mechanisms.

use crate::error::{OptimizerError, Result};

/// Action being validated against the process protection policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessActionKind {
    Terminate,
    Suspend,
    Resume,
    SetPriority,
    SetCpuSets,
    EmptyWorkingSet,
    DynamicThrottle,
}

/// Built-in lowercase names of Windows critical, security, and self processes.
const PROTECTED_PROCESS_NAMES: &[&str] = &[
    "system idle process",
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "winlogon.exe",
    "svchost.exe",
    "dwm.exe",
    "fontdrvhost.exe",
    "ntoskrnl.exe",
    "sihost.exe",
    "taskhostw.exe",
    "ctfmon.exe",
    "audiodg.exe",
    "wudfhost.exe",
    "dasHost.exe",
    // Windows Defender & Security services (must never be disabled/interfered with)
    "msmpeng.exe",
    "nissrv.exe",
    "mpdefendercoreservice.exe",
    "securityhealthservice.exe",
    "securityhealthsystray.exe",
    "sgrmbroker.exe",
    "smartscreen.exe",
    // Self-protection
    "systemoptimizerservice.exe",
    "systemoptimizer.exe",
];

/// Returns true if the PID corresponds to a kernel pseudo-process (Idle = 0, System = 4).
pub fn is_critical_pid(pid: u32) -> bool {
    pid == 0 || pid == 4
}

/// Returns true if the process name matches the built-in critical/security/self protection list.
pub fn is_protected_process_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    PROTECTED_PROCESS_NAMES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(&lower))
}

/// Validates whether an operation is permitted on a target process.
pub fn validate_process_action(
    pid: u32,
    name: &str,
    is_windows_critical: bool,
    is_self: bool,
    action: ProcessActionKind,
) -> Result<()> {
    if is_critical_pid(pid) {
        return Err(OptimizerError::ProtectedProcess {
            name: name.to_string(),
            reason: format!("PID {pid} is a Windows kernel pseudo-process"),
        });
    }

    if is_self {
        return Err(OptimizerError::ProtectedProcess {
            name: name.to_string(),
            reason: "Cannot modify or terminate Rust System Optimizer itself".to_string(),
        });
    }

    if is_windows_critical {
        return Err(OptimizerError::ProtectedProcess {
            name: name.to_string(),
            reason: "Process is marked critical by Windows (IsProcessCritical = true)".to_string(),
        });
    }

    if is_protected_process_name(name) {
        return Err(OptimizerError::ProtectedProcess {
            name: name.to_string(),
            reason: format!(
                "Action {:?} is blocked for protected Windows system/security process",
                action
            ),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_critical_and_security_processes() {
        assert!(is_critical_pid(0));
        assert!(is_critical_pid(4));
        assert!(!is_critical_pid(1234));

        assert!(is_protected_process_name("LSASS.EXE"));
        assert!(is_protected_process_name("MsMpEng.exe"));
        assert!(is_protected_process_name("SystemOptimizerService.exe"));
        assert!(!is_protected_process_name("notepad.exe"));

        assert!(validate_process_action(
            500,
            "csrss.exe",
            false,
            false,
            ProcessActionKind::Terminate
        )
        .is_err());

        assert!(validate_process_action(
            5000,
            "notepad.exe",
            true,
            false,
            ProcessActionKind::SetPriority
        )
        .is_err());

        assert!(validate_process_action(
            5000,
            "notepad.exe",
            false,
            false,
            ProcessActionKind::SetPriority
        )
        .is_ok());
    }
}
