//! The idle shutdown, `daemon.ts` step 10: every `HEARTBEAT_INTERVAL_MS` a
//! daemon that is not paused, has seen no activity for more than
//! `GMAX_DAEMON_IDLE_TIMEOUT_MS` (4 h by default; 0 or less turns it off) and
//! runs no store maintenance logs `Idle for <minutes> minutes, shutting down`
//! and shuts down. Activity is `lastActivity`: searches, read verbs, watcher
//! events, sync progress, a started model server and a review touch it;
//! `ping` and `status` do not.

use crate::daemon::commands::llm::js::string_to_number;
use crate::generation::js_number_string;
use crate::lease::now_ms;
use std::sync::atomic::{AtomicI64, Ordering};

/// `DEFAULT_IDLE_TIMEOUT_MS`.
pub const DEFAULT_TIMEOUT_MS: f64 = 4.0 * 60.0 * 60.0 * 1000.0;
/// `HEARTBEAT_INTERVAL_MS`, the idle check's period.
pub const CHECK_INTERVAL_MS: u64 = 60_000;
/// Step 10's line when the timeout is 0 or less.
pub const DISABLED_LINE: &str = "[daemon] Idle shutdown disabled (GMAX_DAEMON_IDLE_TIMEOUT_MS<=0)";

/// `lastActivity`.
static LAST_ACTIVITY: AtomicI64 = AtomicI64::new(0);

/// `lastActivity = Date.now()`.
pub fn touch() {
    LAST_ACTIVITY.store(now_ms(), Ordering::SeqCst);
}

/// `IDLE_TIMEOUT_MS` from the variable's value: unset or not finite is the
/// default, anything else is `Number(raw)`.
pub fn timeout_ms(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else { return DEFAULT_TIMEOUT_MS };
    let parsed = string_to_number(raw);
    if parsed.is_finite() { parsed } else { DEFAULT_TIMEOUT_MS }
}

pub fn timeout_from_env() -> f64 {
    let raw = std::env::var_os("GMAX_DAEMON_IDLE_TIMEOUT_MS").map(|v| v.to_string_lossy().into_owned());
    timeout_ms(raw.as_deref())
}

/// 1 tick of the idle interval: the line to log when the daemon shuts down.
pub fn check(timeout: f64, now: i64, paused: bool, maintenance: bool) -> Option<String> {
    if paused || (now - LAST_ACTIVITY.load(Ordering::SeqCst)) as f64 <= timeout || maintenance {
        return None;
    }
    Some(line(timeout))
}

/// `Idle for ${Math.round(IDLE_TIMEOUT_MS / 60_000)} minutes, shutting down`;
/// the timeout is positive, where `round` and `Math.round` agree.
pub fn line(timeout: f64) -> String {
    format!("[daemon] Idle for {} minutes, shutting down", js_number_string((timeout / 60_000.0).round()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeout_is_number_of_the_variable_as_node_reads_it() {
        // Expected values from `node -e` over daemon.ts's IDLE_TIMEOUT_MS.
        let d = DEFAULT_TIMEOUT_MS;
        let cases: [(Option<&str>, f64); 16] = [
            (None, d),
            (Some(""), 0.0),
            (Some("0"), 0.0),
            (Some(" 1000 "), 1000.0),
            (Some("1e3"), 1000.0),
            (Some("0x10"), 16.0),
            (Some("-5"), -5.0),
            (Some("abc"), d),
            (Some("Infinity"), d),
            (Some("1e400"), d),
            (Some("90000"), 90000.0),
            (Some("1.5e4"), 15000.0),
            (Some("+7"), 7.0),
            (Some("0b11"), 3.0),
            (Some("\t60000\n"), 60000.0),
            (Some("12px"), d),
        ];
        for (raw, want) in cases {
            assert_eq!(timeout_ms(raw), want, "{raw:?}");
        }
    }

    #[test]
    fn the_line_rounds_the_minutes_as_math_round() {
        for (t, m) in [(1000.0, "0"), (29999.0, "0"), (30000.0, "1"), (90000.0, "2"), (14_400_000.0, "240"), (1e25, "166666666666666700000")] {
            assert_eq!(line(t), format!("[daemon] Idle for {m} minutes, shutting down"));
        }
    }

    #[test]
    fn only_an_idle_unpaused_daemon_with_no_maintenance_shuts_down() {
        touch();
        let at = LAST_ACTIVITY.load(Ordering::SeqCst);
        assert_eq!(check(1000.0, at + 1000, false, false), None, "exactly the timeout is not idle");
        assert!(check(1000.0, at + 1001, false, false).is_some());
        assert_eq!(check(1000.0, at + 5000, true, false), None, "paused");
        assert_eq!(check(1000.0, at + 5000, false, true), None, "maintenance");
    }
}
