//! Verified interactive foreground PID tracker for Session 0 Windows Service protection.
//!
//! Guards against foreground spoofing by:
//! - Rejecting PID 0 / 4 and Session 0 targets.
//! - Verifying the reported PID currently exists and belongs to the exact same Windows Session ID
//!   as the authenticated IPC client.
//! - Rate-limiting rapid report bursts from a client.
//! - Expiring reports strictly via monotonic `std::time::Instant` (immune to wall-clock jumps).

use std::time::{Duration, Instant};

use optimizer_common::{OptimizerError, Result};
use optimizer_ipc::ClientIdentity;
use optimizer_windows::process::enumerate::process_session_id;
use parking_lot::RwLock;

const FOREGROUND_TTL: Duration = Duration::from_secs(6);
const MIN_REPORT_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Debug, Clone)]
struct ForegroundEntry {
    pid: u32,
    session_id: u32,
    reporter_pid: u32,
    reported_at: Instant,
}

#[derive(Debug, Default)]
struct TrackerInner {
    current: Option<ForegroundEntry>,
    last_report_at: Option<Instant>,
    last_reporter_pid: Option<u32>,
}

/// Validates and caches the active desktop foreground PID reported by the interactive GUI client.
#[derive(Debug, Default)]
pub struct ForegroundTracker {
    inner: RwLock<TrackerInner>,
}

impl ForegroundTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates and records a foreground PID report using a custom session resolver (testable).
    pub fn record_report_with<F>(
        &self,
        client: &ClientIdentity,
        reported_pid: Option<u32>,
        now: Instant,
        resolve_target_session: F,
    ) -> Result<bool>
    where
        F: FnOnce(u32) -> Option<u32>,
    {
        // Always validate the reported PID BEFORE rate-limit coalescing so spoofed or
        // cross-session PIDs are deterministically rejected rather than silently coalesced.
        let validated = match reported_pid.filter(|&p| p != 0) {
            None => None,
            Some(4) => {
                return Err(OptimizerError::InvalidArgument(
                    "System PID 4 cannot be reported as an interactive foreground window"
                        .to_string(),
                ));
            }
            Some(pid) => {
                let Some(target_session) = resolve_target_session(pid) else {
                    return Err(OptimizerError::ProcessNotFound { pid });
                };

                if target_session == 0 || target_session != client.session_id {
                    return Err(OptimizerError::AccessDenied {
                        target: format!("pid:{pid}"),
                        detail: format!(
                            "Reported foreground PID {pid} (session {target_session}) does not match client session {}",
                            client.session_id
                        ),
                    });
                }
                Some((pid, target_session))
            }
        };

        // Enforce rate-limit on rapid valid heartbeat bursts from the same client PID.
        {
            let guard = self.inner.read();
            if guard.last_reporter_pid == Some(client.pid)
                && let Some(last) = guard.last_report_at
                    && now.saturating_duration_since(last) < MIN_REPORT_INTERVAL {
                        return Ok(false);
                    }
        }

        let mut guard = self.inner.write();
        guard.current = validated.map(|(pid, session_id)| ForegroundEntry {
            pid,
            session_id,
            reporter_pid: client.pid,
            reported_at: now,
        });
        guard.last_report_at = Some(now);
        guard.last_reporter_pid = Some(client.pid);
        Ok(true)
    }

    /// Validates against live Windows OS session mapping (`ProcessIdToSessionId`) and records report.
    pub fn record_report(&self, client: &ClientIdentity, reported_pid: Option<u32>) -> Result<bool> {
        self.record_report_with(client, reported_pid, Instant::now(), process_session_id)
    }

    /// Clears the cached foreground PID if it belonged to `session_id` (e.g., on user lock/logoff/switch).
    pub fn clear_for_session(&self, session_id: u32) -> bool {
        let mut guard = self.inner.write();
        if guard
            .current
            .as_ref()
            .is_some_and(|e| e.session_id == session_id)
        {
            guard.current = None;
            true
        } else {
            false
        }
    }

    /// Returns the currently valid foreground PID if not expired under monotonic `Instant` TTL.
    pub fn effective_pid(&self) -> Option<u32> {
        self.effective_pid_at(Instant::now())
    }

    pub fn effective_pid_at(&self, now: Instant) -> Option<u32> {
        let guard = self.inner.read();
        guard.current.as_ref().and_then(|entry| {
            if entry.pid != 0
                && entry.session_id != 0
                && entry.reporter_pid != 0
                && now.saturating_duration_since(entry.reported_at) <= FOREGROUND_TTL
            {
                Some(entry.pid)
            } else {
                None
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_client(pid: u32, session_id: u32) -> ClientIdentity {
        ClientIdentity {
            pid,
            session_id,
            username: Some("HOST\\alice".into()),
            user_sid: Some("S-1-5-21-1000-1001".into()),
            is_elevated: false,
            exe_path: Some("C:\\Program Files\\RustSystemOptimizer\\SystemOptimizer.exe".into()),
        }
    }

    #[test]
    fn validates_session_existence_rate_limit_and_monotonic_ttl() {
        let tracker = ForegroundTracker::new();
        let client = mk_client(9000, 1);
        let t0 = Instant::now();

        // Cross-session spoof rejected
        assert!(tracker
            .record_report_with(&client, Some(2222), t0, |_| Some(2))
            .is_err());

        // Session 0 target rejected
        assert!(tracker
            .record_report_with(&client, Some(3333), t0, |_| Some(0))
            .is_err());

        // Missing PID rejected
        assert!(tracker
            .record_report_with(&client, Some(4444), t0, |_| None)
            .is_err());

        // Valid same-session PID accepted
        let accepted = tracker
            .record_report_with(&client, Some(1234), t0, |_| Some(1))
            .expect("valid same-session report");
        assert!(accepted);
        assert_eq!(tracker.effective_pid_at(t0 + Duration::from_secs(2)), Some(1234));

        // Burst within 150ms coalesced (returns false, keeps prior valid PID)
        let burst = tracker
            .record_report_with(&client, Some(5678), t0 + Duration::from_millis(50), |_| Some(1))
            .expect("burst should coalesce");
        assert!(!burst);
        assert_eq!(tracker.effective_pid_at(t0 + Duration::from_millis(60)), Some(1234));

        // Expires strictly after 6s monotonic TTL
        assert_eq!(tracker.effective_pid_at(t0 + Duration::from_secs(7)), None);

        // Clearing session 2 does NOT affect session 1; clearing session 1 clears immediately
        let accepted2 = tracker
            .record_report_with(&client, Some(1234), t0 + Duration::from_secs(8), |_| Some(1))
            .expect("re-record");
        assert!(accepted2);
        assert!(!tracker.clear_for_session(2));
        assert_eq!(tracker.effective_pid_at(t0 + Duration::from_secs(9)), Some(1234));
        assert!(tracker.clear_for_session(1));
        assert_eq!(tracker.effective_pid_at(t0 + Duration::from_secs(9)), None);
    }
}
