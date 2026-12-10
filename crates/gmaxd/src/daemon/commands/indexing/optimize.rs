//! `optimize`: `Daemon.runOptimize`, 1 version cleanup pass
//! (`runVersionCleanup` with no watcher grace) through
//! `crate::maint::cleanup`, answered as `{ ok, compaction, error? }`. A
//! second `optimize` while a pass runs answers that pass's outcome
//! (`cleanupPromise`).
//!
//! The pass is the coordinator's exclusive `version-cleanup`, queueing
//! shared work: reads run while it quiesces and again during the prune
//! (`openVersionCleanupReadWindow`), other shared work waits, watching is
//! refused busy.
//!
//! The quiesce holds every watcher's writes and keeps its subscription
//! (`watcherManager.pauseAll(0)`): events keep queuing, a running batch is
//! cancelled and a running catch-up aborted. After the pass the watchers
//! resume (`resumePaused`), and only a root whose catch-up the hold
//! interrupted or that asked for one meanwhile walks again; a daemon paused
//! or stopping meanwhile keeps its watchers detached (`quiesceAll`).
//!
//! A pause or shutdown stops the pass (`runExclusive`'s controller): while
//! it quiesces, it ends after the drain with the pause's error; in the
//! exclusive lease wait with a plain `Aborted`; after the lease, before the
//! read window and before the receipt, with the pause's error again; during
//! the prune, with Node's cancelled cleanup errors and an uncertain receipt
//! (`crate::maint::cleanup::run_until`).
//!
//! Differs from Node: each held watcher releases its own shared store lease
//! for the cleanup's exclusive one and takes it back on resume (Node's 1
//! `VectorDB` upgrades its lease). The prune's read window opens only when
//! the served store is at the version the prune keeps (Node closes and
//! reopens its handles there).

use super::{Ctx, ops};
use crate::daemon::commands::indexing::ops::Refusal;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;

/// `skippedCompaction(reason)`.
fn skipped(reason: &str) -> Value {
    json!({
        "status": "skipped",
        "reason": reason,
        "at": crate::maint::host::now_ms(),
        "attempts": 0,
        "elapsedMs": 0,
    })
}

pub type Cleanup = Shared<BoxFuture<'static, Result<Value, Refusal>>>;

/// `cleanupPromise`: the pass running, if any, with its number.
static CLEANUP: Mutex<Option<(u64, Cleanup)>> = Mutex::new(None);
static PASSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether a pass is running (`versionCleanupActive`): no idle shutdown then.
pub fn running() -> bool {
    CLEANUP.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The pass running, to wait for at shutdown.
pub fn current() -> Option<Cleanup> {
    CLEANUP.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, run)| run.clone())
}

/// The `optimize` answer.
pub async fn optimize(ctx: Ctx) -> Value {
    if ctx.slot.get().is_none() {
        return answer(Err(Refusal::plain("daemon resources not ready")));
    }
    answer(run_version_cleanup(ctx, 0).await)
}

/// `runVersionCleanup(watcherGraceMs)`: joins the pass running or starts one.
pub async fn run_version_cleanup(ctx: Ctx, watcher_grace_ms: u64) -> Result<Value, Refusal> {
    start_version_cleanup(ctx, watcher_grace_ms).await
}

/// The synchronous part of `runVersionCleanup`: a new pass stamps
/// `lastCleanupAttempt` and clears `cleanupRetrySoon` before it is
/// registered as `cleanupPromise`; its outcome resets or counts
/// `cleanupFailures`, and it leaves `cleanupPromise` as it ends.
pub fn start_version_cleanup(ctx: Ctx, watcher_grace_ms: u64) -> Cleanup {
    let mut running = CLEANUP.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, run)) = running.as_ref() {
        return run.clone();
    }
    crate::daemon::maintenance::version_attempt_started();
    let id = PASSES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let run = async move {
        let outcome = version_cleanup(ctx, watcher_grace_ms).await;
        crate::daemon::maintenance::version_attempt_ended(outcome.is_ok());
        let mut running = CLEANUP.lock().unwrap_or_else(|e| e.into_inner());
        if running.as_ref().is_some_and(|(n, _)| *n == id) {
            *running = None;
        }
        outcome
    }
    .boxed()
    .shared();
    *running = Some((id, run.clone()));
    run
}

/// `{ ok: status === "completed", compaction, error: reason ?? status }`,
/// or the thrown error as `errorResponse` answers it.
fn answer(outcome: Result<Value, Refusal>) -> Value {
    match outcome {
        Ok(compaction) => {
            let completed = compaction["status"] == "completed";
            let mut out = json!({"ok": completed, "compaction": compaction});
            if !completed {
                let reason = compaction.get("reason").filter(|r| r.is_string()).unwrap_or(&compaction["status"]).clone();
                out["error"] = reason;
            }
            out
        }
        Err(refusal) => refusal.response(),
    }
}

/// What `version-cleanup` admits while it is pending and during the prune:
/// the read verbs, search, documents and project stats.
fn cleanup_read(name: &str) -> bool {
    crate::verbs::VERB_NAMES.contains(&name) || ["search", "keyword-search", "documents", "project-stats"].contains(&name)
}

fn heavy() -> Result<(), Refusal> {
    crate::daemon::pressure::assert_heavy_operation_admission("version-cleanup").map_err(|m| Refusal::plain(&m))
}

/// `performVersionCleanup(watcherGraceMs)`.
async fn version_cleanup(ctx: Ctx, watcher_grace_ms: u64) -> Result<Value, Refusal> {
    if ops::paused_reason().is_some() || crate::daemon::pressure::stopping() || ctx.slot.get().is_none() {
        return Err(Refusal::plain("daemon resources not ready for version cleanup"));
    }
    const DEFERRED: &str = "project or full-text indexing is active; version cleanup deferred without closing reads";
    if ops::any_active(ops::MAINTENANCE_DEFERRING_OPERATIONS) {
        crate::daemon::maintenance::version_retry_soon();
        return Ok(skipped(DEFERRED));
    }
    heavy()?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = ops::exclusive_with_stop("version-cleanup", true, Some(cleanup_read), &stop)?;
    let mut paused_watchers = false;
    let outcome = exclusive_pass(&ctx, &gate, &stop, watcher_grace_ms, &mut paused_watchers).await;
    drop(gate);
    // `finally`: the watchers resume, or stay detached on a daemon paused
    // meanwhile.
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
    outcome
}

/// The quiesce (every watcher's writes held) and the pass.
async fn exclusive_pass(
    ctx: &Ctx,
    gate: &ops::Exclusive,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    watcher_grace_ms: u64,
    paused_watchers: &mut bool,
) -> Result<Value, Refusal> {
    heavy()?;
    *paused_watchers = true;
    let projects = ctx.projects.clone();
    tokio::task::spawn_blocking(move || projects.pause_all(watcher_grace_ms)).await.map_err(|e| Refusal::plain(&e.to_string()))?;
    gate.enter().await?;
    heavy()?;
    let store_dir = ctx.projects.store_dir().to_string();
    if !Path::new(&store_dir).join("chunks.lance").is_dir() {
        return Ok(skipped("no indexed table"));
    }
    let slot = ctx.slot.clone();
    let allow_reads = |version: u64| {
        if slot.get().is_some_and(|s| s.version == version) {
            if let Err(e) = gate.open_read_window(cleanup_read) {
                eprintln!("[daemon] Version cleanup read window: {e}");
            }
        }
    };
    let mut compaction =
        crate::maint::cleanup::run_until(Path::new(&store_dir), crate::maint::cleanup::MAX_CLEANUP_VERSIONS, Some(stop.clone()), allow_reads)
            .await
            .map_err(|e| {
                if e.downcast_ref::<crate::maint::cleanup::Stopped>().is_some() {
                    ops::abort_reason()
                } else {
                    Refusal::plain(&format!("{e:#}"))
                }
            })?;
    // Node's CompactionResult carries no helper receipt.
    if let Some(m) = compaction.as_object_mut() {
        m.shift_remove("prune");
    }
    crate::daemon::maintenance::version_completed(&compaction);
    eprintln!("[daemon] Version cleanup completed: {compaction}");
    Ok(compaction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_follows_the_compaction_status() {
        let done = answer(Ok(json!({"status": "completed", "reason": "r"})));
        assert_eq!(done, json!({"ok": true, "compaction": {"status": "completed", "reason": "r"}}));
        let deferred = answer(Ok(skipped("busy")));
        assert_eq!(deferred["ok"], false);
        assert_eq!(deferred["error"], "busy");
        assert_eq!(deferred["compaction"]["attempts"], 0);
        let no_reason = answer(Ok(json!({"status": "failed"})));
        assert_eq!(no_reason["error"], "failed");
        assert_eq!(answer(Err(Refusal::plain("daemon resources not ready"))), json!({"ok": false, "error": "daemon resources not ready"}));
        assert_eq!(
            answer(Err(Refusal::busy("repair"))),
            json!({"ok": false, "error": "daemon busy: exclusive operation repair is pending", "code": "DAEMON_BUSY"})
        );
    }
}
