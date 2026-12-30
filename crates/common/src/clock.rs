//! Monotonic clock utilities strictly separated from system UTC wall-clock time.
//!
//! - Use [`MonotonicClock`] (`std::time::Instant`) for ALL elapsed durations, CPU sampling
//!   intervals, scheduling observation windows, hysteresis timers, cooldowns, and expiry checks.
//! - Use [`utc_now_ms`] ONLY for persisted log timestamps, SQLite history rows, and UI display.

use std::time::{Duration, Instant};

/// Process-local monotonic clock backed by `std::time::Instant` (`QueryPerformanceCounter` on Windows).
///
/// Immune to NTP adjustments, daylight-saving transitions, and manual system clock jumps.
#[derive(Debug, Clone)]
pub struct MonotonicClock {
    origin: Instant,
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MonotonicClock {
    /// Creates a new monotonic clock anchored at the current instant.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }

    /// Returns monotonically non-decreasing milliseconds elapsed since this clock was created.
    pub fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    /// Returns elapsed `Duration` since this clock was created.
    pub fn elapsed(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Returns current system UTC wall-clock timestamp in milliseconds since UNIX epoch.
///
/// MUST NOT be used for computing sampling intervals, scheduler durations, or cooldowns.
pub fn utc_now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_clock_never_decreases() {
        let clock = MonotonicClock::new();
        let t1 = clock.now_ms();
        std::thread::sleep(Duration::from_millis(5));
        let t2 = clock.now_ms();
        assert!(t2 >= t1);
    }
}
