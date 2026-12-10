//! The daemon's periodic store maintenance (`Daemon.startVersionCleanupLoop`
//! and `startBoundedCleanupLoop` in `src/lib/daemon/daemon.ts`). Node's
//! full-table maintenance timer never runs (`fullTableMaintenanceDisabled()`
//! is always true); its path and id index checks are `write::index_check`.
//!
//! Every 60 s the version cleanup is asked first, then the bounded one, as
//! Node's 2 intervals made one after the other fire. A version cleanup pass
//! is `optimize`'s pass (`commands::indexing::optimize`) with a 30 s watcher
//! grace; it runs when the last attempt is older than its interval: 1 min,
//! or 5 min once a completed pass left no eligible versions, and after
//! failures 5, 10, 20, 40, then 60 min. Then bounded deleted-row
//! maintenance (`bounded`) and the full-text refresh loop, new in gmaxd
//! (`fts`).

use serde_json::Value;
use std::sync::Mutex;

pub mod bounded;
pub mod fts;

/// `WATCHER_MAINTENANCE_GRACE_MS`.
pub const WATCHER_MAINTENANCE_GRACE_MS: u64 = 30_000;
/// The loops' `setInterval(..., 60_000)`.
pub const TICK_MS: u64 = 60_000;

#[derive(Default)]
struct Version {
    /// `lastCleanupAttempt`.
    last_attempt: i64,
    /// `cleanupRetrySoon`.
    retry_soon: bool,
    /// `cleanupFailures`.
    failures: u32,
    /// `vectorDb.lastVersionCleanupResult`, gone with the store handle a
    /// pause replaces.
    last_result: Option<Value>,
}

static VERSION: Mutex<Version> = Mutex::new(Version { last_attempt: 0, retry_soon: false, failures: 0, last_result: None });

fn version() -> std::sync::MutexGuard<'static, Version> {
    VERSION.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> i64 {
    crate::maint::host::now_ms()
}

pub fn version_attempt_started() {
    let mut v = version();
    v.last_attempt = now_ms();
    v.retry_soon = false;
}

pub fn version_attempt_ended(ok: bool) {
    let mut v = version();
    if ok {
        v.failures = 0;
    } else {
        v.failures += 1;
    }
}

pub fn version_retry_soon() {
    version().retry_soon = true;
}

pub fn version_completed(result: &Value) {
    version().last_result = Some(result.clone());
}

/// `versionCleanupStatus()`.
pub fn version_status() -> Option<Value> {
    version().last_result.clone()
}

/// A pause replaces Node's `VectorDB`, and its last result with it.
pub fn forget_version_status() {
    version().last_result = None;
}

fn interval_of(v: &Version) -> i64 {
    if v.failures > 0 {
        return (5 * 60_000 * 2i64.pow(v.failures.min(16) - 1)).min(60 * 60_000);
    }
    let settled = v.last_result.as_ref().is_some_and(|r| r["eligibleVersionsRemaining"].as_f64() == Some(0.0));
    if !v.retry_soon && settled { 5 * 60_000 } else { 60_000 }
}

/// `versionCleanupIntervalMs()`.
pub fn version_interval_ms() -> i64 {
    interval_of(&version())
}

pub fn last_version_attempt() -> i64 {
    version().last_attempt
}

/// `(versionCleanupStatus()?.eligibleVersionsRemaining ?? 1) > 0`.
pub fn versions_remain() -> bool {
    version().last_result.as_ref().map(|r| r["eligibleVersionsRemaining"].as_f64().unwrap_or(f64::NAN)).is_none_or(|n| n > 0.0 || n.is_nan())
}

/// The shared refusals of both loops: resources not open, stopping,
/// paused, or the coordinator not open.
fn idle_daemon(ctx: &crate::daemon::commands::indexing::Ctx) -> bool {
    use crate::daemon::commands::indexing::ops;
    ctx.slot.get().is_some()
        && !crate::daemon::pressure::stopping()
        && ops::paused_reason().is_none()
        && ops::status() == "open"
}

/// 1 tick of `startVersionCleanupLoop`.
fn version_tick(ctx: &crate::daemon::commands::indexing::Ctx) {
    use crate::daemon::commands::indexing::optimize;
    let interval = version_interval_ms();
    if !idle_daemon(ctx) || optimize::running() || now_ms() - last_version_attempt() < interval {
        return;
    }
    let run = optimize::start_version_cleanup(ctx.clone(), WATCHER_MAINTENANCE_GRACE_MS);
    tokio::spawn(async move {
        if let Err(e) = run.await {
            eprintln!("[daemon] Version cleanup deferred: {}", e.message);
        }
    });
}

/// Shutdown's operation drain for the passes these loops started: each is
/// stopped by `ops::close()`; wait for them at most `bound`.
pub async fn drain(bound: std::time::Duration) {
    let version = crate::daemon::commands::indexing::optimize::current();
    let bounded = bounded::current();
    let fts = fts::current();
    let _ = tokio::time::timeout(bound, async move {
        if let Some(run) = version {
            let _ = run.await;
        }
        if let Some(run) = bounded {
            let _ = run.await;
        }
        if let Some(run) = fts {
            run.await;
        }
    })
    .await;
}

/// Both loops, from the moment the daemon's resources are open; the
/// returned task ends with the daemon.
pub fn start(ctx: crate::daemon::commands::indexing::Ctx) -> tokio::task::JoinHandle<()> {
    bounded::loop_started();
    tokio::spawn(async move {
        let every = std::time::Duration::from_millis(TICK_MS);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tick.tick().await;
            if crate::daemon::pressure::stopping() {
                return;
            }
            version_tick(&ctx);
            bounded::tick(&ctx);
            fts::tick(&ctx);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_version_interval_follows_node() {
        let mut v = Version::default();
        assert_eq!(interval_of(&v), 60_000);
        v.last_result = Some(json!({"eligibleVersionsRemaining": 3}));
        assert_eq!(interval_of(&v), 60_000);
        v.last_result = Some(json!({"eligibleVersionsRemaining": 0}));
        assert_eq!(interval_of(&v), 300_000);
        v.retry_soon = true;
        assert_eq!(interval_of(&v), 60_000);
        let minutes: Vec<i64> = (1..=6)
            .map(|f| {
                v.failures = f;
                interval_of(&v) / 60_000
            })
            .collect();
        assert_eq!(minutes, [5, 10, 20, 40, 60, 60]);
    }
}
