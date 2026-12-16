//! The full-text index refresh loop, new in gmaxd: Node's daemon never
//! refreshes `content_idx` (its `gmax fts-refresh` is run by hand), so every
//! saved file adds rows each search reads and tokenizes outside the index.
//!
//! Every 10 min (`GMAX_FTS_REFRESH_INTERVAL_MS`) the loop reads how many rows sit outside the index. At
//! 5,000 or more (`GMAX_FTS_REFRESH_MIN_ROWS`) it runs an exclusive `fts-refresh` pass: the watchers are
//! held as for a version cleanup, reads keep answering, and
//! `gmaxd maint --fts-refresh` runs 1 bounded batch per child process (the
//! refresh's 1 GiB RSS admission is the child's own) until no row is left or
//! 16 batches ran. Then the served store reopens on the new segments.
//!
//! Each batch adds a segment, and the refresh refuses at 256. The loop
//! stops itself at 240 segments, and on an attempt left uncertain, which a
//! person inspects and acknowledges (`gmaxd maint --fts-refresh
//! --acknowledge-uncertain`); both are logged once.

use super::{WATCHER_MAINTENANCE_GRACE_MS, idle_daemon, now_ms};
use crate::daemon::commands::indexing::{Ctx, ops};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use ops::Refusal;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const CHECK_INTERVAL_MS: i64 = 10 * 60_000;
pub const MIN_UNINDEXED_ROWS: u64 = 5_000;
const MAX_BATCHES_PER_PASS: usize = 16;
pub const SEGMENT_STOP: u64 = 240;

/// `GMAX_FTS_REFRESH_MIN_ROWS` and `GMAX_FTS_REFRESH_INTERVAL_MS`, when set
/// to a positive whole number.
fn env_or<T: std::str::FromStr + PartialOrd + Default>(name: &str, fallback: T) -> T {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<T>().ok()).filter(|v| *v > T::default()).unwrap_or(fallback)
}

fn min_rows() -> u64 {
    env_or("GMAX_FTS_REFRESH_MIN_ROWS", MIN_UNINDEXED_ROWS)
}

fn interval_ms() -> i64 {
    env_or("GMAX_FTS_REFRESH_INTERVAL_MS", CHECK_INTERVAL_MS)
}

type Pass = Shared<BoxFuture<'static, ()>>;

struct State {
    last_check: i64,
    /// Why the loop stopped itself, until the daemon restarts.
    blocked: Option<String>,
    running: Option<Pass>,
}

static STATE: Mutex<State> = Mutex::new(State { last_check: 0, blocked: None, running: None });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The pass running, to wait for at shutdown.
pub fn current() -> Option<Pass> {
    state().running.clone()
}

fn block(reason: String) {
    eprintln!("[daemon] FTS refresh stopped: {reason}");
    state().blocked = Some(reason);
}

/// What the pass admits while it is pending and exclusive: the read verbs,
/// search, documents and project stats, as a version cleanup does.
fn reads(name: &str) -> bool {
    crate::verbs::VERB_NAMES.contains(&name) || ["search", "keyword-search", "documents", "project-stats"].contains(&name)
}

/// Whether a pass is due: rows enough outside the index, segments left.
pub fn due(coverage: &Value) -> Result<bool, String> {
    let unindexed = coverage["unindexedRows"].as_u64().unwrap_or(0);
    let segments = coverage["segments"].as_u64().unwrap_or(0);
    if unindexed < min_rows() {
        return Ok(false);
    }
    if segments >= SEGMENT_STOP {
        return Err(format!(
            "{segments} full-text segments, the refresh stops at {SEGMENT_STOP}; {unindexed} rows stay outside the index until the segments are merged"
        ));
    }
    Ok(true)
}

/// 1 tick of the loop, from the maintenance interval.
pub fn tick(ctx: &Ctx) {
    use crate::daemon::commands::indexing::optimize;
    if !idle_daemon(ctx) || optimize::running() || super::bounded::running() {
        return;
    }
    {
        let mut s = state();
        if s.running.is_some() || s.blocked.is_some() || now_ms() - s.last_check < interval_ms() {
            return;
        }
        s.last_check = now_ms();
    }
    let ctx = ctx.clone();
    let run = async move {
        if let Err(e) = pass(ctx).await {
            eprintln!("[daemon] FTS refresh deferred: {}", e.message);
        }
        state().running = None;
    }
    .boxed()
    .shared();
    state().running = Some(run.clone());
    tokio::spawn(run);
}

async fn coverage(store_dir: &str) -> Result<Value, Refusal> {
    crate::maint::fts::coverage(Path::new(store_dir)).await.map_err(|e| Refusal::plain(&format!("{e:#}")))
}

async fn pass(ctx: Ctx) -> Result<(), Refusal> {
    let store_dir = ctx.projects.store_dir().to_string();
    // A store with no full-text index has nothing to refresh (`fts-build` makes one).
    let indexed = ctx.slot.get().is_some_and(|s| s.indices.iter().any(|(name, _, _)| name == "content_idx"));
    if !indexed || !Path::new(&store_dir).join("chunks.lance").is_dir() {
        return Ok(());
    }
    match due(&coverage(&store_dir).await?) {
        Ok(false) => return Ok(()),
        Ok(true) => {}
        Err(reason) => {
            block(reason);
            return Ok(());
        }
    }
    if ops::any_active(ops::MAINTENANCE_DEFERRING_OPERATIONS) {
        return Ok(());
    }
    crate::daemon::pressure::assert_heavy_operation_admission("fts-refresh").map_err(|m| Refusal::plain(&m))?;
    let stop = Arc::new(AtomicBool::new(false));
    let gate = ops::exclusive_with_stop("fts-refresh", true, Some(reads), &stop)?;
    let mut paused_watchers = false;
    let outcome = batches(&ctx, &gate, &stop, &store_dir, &mut paused_watchers).await;
    drop(gate);
    let projects = ctx.projects.clone();
    if paused_watchers && projects.is_held() {
        let _ = tokio::task::spawn_blocking(move || {
            if crate::daemon::pressure::stopping() {
                return;
            }
            if ops::paused_reason().is_none() {
                projects.resume_paused();
            } else {
                projects.quiesce_all();
            }
        })
        .await;
    }
    if outcome.as_ref().is_ok_and(|n| *n > 0) {
        let slot = ctx.slot.clone();
        let handle = tokio::runtime::Handle::current();
        let _ = tokio::task::spawn_blocking(move || slot.after_commit(&handle)).await;
    }
    outcome.map(drop)
}

/// The held watchers and the batches; answers how many were committed.
async fn batches(
    ctx: &Ctx,
    gate: &ops::Exclusive,
    stop: &AtomicBool,
    store_dir: &str,
    paused_watchers: &mut bool,
) -> Result<usize, Refusal> {
    *paused_watchers = true;
    let projects = ctx.projects.clone();
    tokio::task::spawn_blocking(move || projects.pause_all(WATCHER_MAINTENANCE_GRACE_MS))
        .await
        .map_err(|e| Refusal::plain(&e.to_string()))?;
    gate.enter().await?;
    if let Err(e) = gate.open_read_window(reads) {
        eprintln!("[daemon] FTS refresh read window: {}", e.message);
    }
    let started = std::time::Instant::now();
    let (mut committed, mut rows) = (0usize, 0u64);
    let mut remaining = 0u64;
    for _ in 0..MAX_BATCHES_PER_PASS {
        if stop.load(Ordering::SeqCst) || crate::daemon::pressure::stopping() || ops::paused_reason().is_some() {
            break;
        }
        let cov = coverage(store_dir).await?;
        remaining = cov["unindexedRows"].as_u64().unwrap_or(0);
        if remaining == 0 {
            break;
        }
        if let Err(reason) = due(&json!({"unindexedRows": u64::MAX, "segments": cov["segments"]})) {
            block(reason);
            break;
        }
        let version = cov["version"].as_u64().unwrap_or(0);
        let out = child_batch(store_dir, version).await?;
        if out["outcome"] != "completed" {
            let error = out["error"].as_str().unwrap_or("no outcome").to_string();
            if error.contains("uncertain") {
                block(error.clone());
            }
            return Err(Refusal::plain(&error));
        }
        committed += 1;
        rows += out["result"]["batchRows"].as_u64().unwrap_or(0);
        remaining = out["result"]["remainingRows"].as_u64().unwrap_or(remaining);
    }
    eprintln!(
        "[daemon] FTS refresh completed: {}",
        json!({"batches": committed, "rows": rows, "remainingRows": remaining, "elapsedMs": started.elapsed().as_millis() as u64})
    );
    Ok(committed)
}

/// `gmaxd maint --store <dir> --fts-refresh --expected-version <v>`, its
/// last stdout line.
async fn child_batch(store_dir: &str, version: u64) -> Result<Value, Refusal> {
    let store_dir = store_dir.to_string();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let output = crate::sys::process::gmaxd(exe)
            .args(["maint", "--store", &store_dir, "--fts-refresh", "--expected-version", &version.to_string()])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let last = stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
        serde_json::from_str(last).map_err(|_| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            format!("FTS refresh child answered no result ({}): {}", output.status, stderr.trim().lines().last().unwrap_or(""))
        })
    })
    .await
    .map_err(|e| Refusal::plain(&e.to_string()))?
    .map_err(|e| Refusal::plain(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_is_due_at_5000_rows_and_stops_at_240_segments() {
        assert_eq!(due(&json!({"unindexedRows": 4_999, "segments": 29})), Ok(false));
        assert_eq!(due(&json!({"unindexedRows": 5_000, "segments": 29})), Ok(true));
        assert_eq!(due(&json!({"unindexedRows": 0, "segments": 250})), Ok(false));
        assert!(due(&json!({"unindexedRows": 5_000, "segments": 240})).unwrap_err().contains("merged"));
    }
}
