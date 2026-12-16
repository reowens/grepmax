//! The registered projects left `pending` or `error`, indexed by the daemon
//! (`src/lib/daemon/daemon.ts`): startup step 8b, `indexPendingProject` and
//! its retry (`schedulePendingIndexRetry`, `clearPendingIndexRetry`).
//!
//! At startup, once step 8's watches are done, every project the registry
//! held before step 8 with status `pending` or `error`, no rebuild id and a
//! root that is there is indexed in the background, 1 at a time, stopping
//! before the next once the daemon stops or pauses. Each runs under its
//! project lock and the shared `index-pending` operation: the full sync, then
//! the stamp after a clean sync, `pending` again after a degraded one and
//! `error` after a failure, each of those 2 with a retry 30 s later (at most
//! 5 per root, cleared by a clean sync, `add`'s included); then the forced
//! path and id index check and the watcher if something wants the root.
//!
//! Differs from Node: gmaxd has no maintenance timer to pause around the
//! sync (`pauseMaintenanceLoop`), and a remote background-embedding route,
//! which Node may run, is always skipped, as gmaxd embeds only locally. A
//! pause clears no timer here; a timer that fires while paused does nothing,
//! the same outcome, since a daemon never leaves a pause. Each run takes its
//! lock and admission through `ops::Request`, so a pause or shutdown while it
//! waits for its project lock ends it `Aborted`, logged by its caller.
//! Shutdown sets the stop flag of each run, as Node's shutdown aborts its
//! controllers, and [`shutdown`] waits for the runs to end.

use crate::daemon::commands::indexing::index::{Reindex, Synced, reindex_one};
use crate::daemon::commands::indexing::{Ctx, ops};
use crate::generation::registry::{
    FullSyncStamp, RawEntry, RegistryConflict, get_project, get_project_raw, load_raw, register_project,
    stamp_project_full_sync,
};
use crate::walk::node_path::basename;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// The delay of 1 retry.
const RETRY_DELAY: Duration = Duration::from_millis(30_000);
/// The retries 1 root may have until a clean sync clears them.
const MAX_RETRIES: u32 = 5;

/// `pendingIndexRetryTimers` and `pendingIndexRetryCounts`.
#[derive(Default)]
struct Retries {
    timers: HashMap<String, tokio::task::AbortHandle>,
    counts: HashMap<String, u32>,
}

impl Retries {
    /// `schedulePendingIndexRetry`'s bookkeeping: false when the root
    /// already waits or has had its 5; else the attempt is counted.
    fn admit(&mut self, root: &str) -> bool {
        if self.timers.contains_key(root) {
            return false;
        }
        let attempts = self.counts.get(root).copied().unwrap_or(0);
        if attempts >= MAX_RETRIES {
            return false;
        }
        self.counts.insert(root.to_string(), attempts + 1);
        true
    }

    /// `clearPendingIndexRetry`.
    fn clear(&mut self, root: &str) {
        if let Some(timer) = self.timers.remove(root) {
            timer.abort();
        }
        self.counts.remove(root);
    }

    /// Shutdown's part: every timer stopped, every count dropped.
    fn clear_all(&mut self) {
        for (_, timer) in self.timers.drain() {
            timer.abort();
        }
        self.counts.clear();
    }
}

static RETRIES: LazyLock<Mutex<Retries>> = LazyLock::new(Default::default);

fn retries() -> MutexGuard<'static, Retries> {
    RETRIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Set by [`shutdown`]: nothing starts after it.
static CLOSED: AtomicBool = AtomicBool::new(false);

/// `shuttingDown`: a `shutdown` command, a signal or [`shutdown`] begun.
fn stopping() -> bool {
    CLOSED.load(Ordering::SeqCst) || crate::daemon::pressure::stopping()
}

/// The stop flags of the runs in flight (`shutdownAbortControllers`).
static RUNS: LazyLock<Mutex<Vec<Weak<AtomicBool>>>> = LazyLock::new(Default::default);
static RUNS_ENDED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// 1 run in flight; its stop flag leaves the list when it drops.
struct Run {
    stop: Arc<AtomicBool>,
}

impl Run {
    /// Tracks `stop`, the run's request flag, so [`shutdown`] sets the same
    /// flag its lock wait and its sync read.
    fn enter(stop: Arc<AtomicBool>) -> Self {
        let mut runs = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        runs.retain(|w| w.strong_count() > 0);
        runs.push(Arc::downgrade(&stop));
        Run { stop }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let mut runs = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        runs.retain(|w| w.upgrade().is_some_and(|s| !Arc::ptr_eq(&s, &self.stop)));
        drop(runs);
        RUNS_ENDED.notify_waiters();
    }
}

/// `listProjects()` as startup reads it before step 8. A registry that does
/// not read gives nothing to index here; step 8 logs its error.
pub fn snapshot(home: &std::path::Path) -> Vec<RawEntry> {
    load_raw(home).unwrap_or_default()
}

/// Step 8b's filter: `pending` or `error`, no rebuild id, the root there.
fn pending_root(entry: &RawEntry) -> Option<&str> {
    if !matches!(entry.get("status").and_then(Value::as_str), Some("pending" | "error"))
        || crate::verbs::truthy(entry.get("rebuildId")) {
        return None;
    }
    let root = entry.get("root")?.as_str()?;
    (std::path::Path::new(root).exists() && !crate::walk::private::blocked(root)).then_some(root)
}

fn pending_roots(all: &[RawEntry]) -> Vec<String> {
    all.iter().filter_map(pending_root).map(str::to_owned).collect()
}

/// Startup step 8b, once `step8` (the watches) is done: the projects of
/// `all` left pending or in error, indexed 1 at a time in the background.
/// The handle ends when step 8 and every startup run have.
pub fn after_watching(ctx: Ctx, all: Vec<RawEntry>, step8: JoinHandle<()>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _ = step8.await;
        let pending = if ops::paused_reason().is_some() { Vec::new() } else { pending_roots(&all) };
        for root in pending {
            if stopping() || ops::paused_reason().is_some() {
                return;
            }
            if let Err(e) = index_pending_project(ctx.clone(), root.clone()).await {
                eprintln!("[daemon] Failed to index pending {}: {e:#}", basename(&root));
            }
        }
    })
}

/// `schedulePendingIndexRetry(root)`: `indexPendingProject` again in 30 s,
/// unless the root already waits, has had 5 retries or the daemon stops.
pub fn schedule_retry(ctx: &Ctx, root: &str) {
    if stopping() {
        return;
    }
    let mut all = retries();
    if !all.admit(root) {
        return;
    }
    let (ctx, r) = (ctx.clone(), root.to_string());
    let timer = tokio::spawn(async move {
        tokio::time::sleep(RETRY_DELAY).await;
        retries().timers.remove(&r);
        if stopping() || ops::paused_reason().is_some() {
            return;
        }
        if let Err(e) = index_pending_project(ctx, r).await {
            eprintln!("[daemon] unhandledRejection: {e:#}");
        }
    });
    all.timers.insert(root.to_string(), timer.abort_handle());
}

/// `clearPendingIndexRetry(root)`.
pub fn clear_retry(root: &str) {
    retries().clear(root);
}

/// Shutdown's part: no retry fires any more, every run in flight is told to
/// stop, and this returns once they all have ended.
pub async fn shutdown() {
    CLOSED.store(true, Ordering::SeqCst);
    retries().clear_all();
    loop {
        let ended = RUNS_ENDED.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        let live: Vec<Arc<AtomicBool>> =
            RUNS.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(Weak::upgrade).collect();
        if live.is_empty() {
            return;
        }
        for stop in &live {
            stop.store(true, Ordering::SeqCst);
        }
        drop(live);
        let _ = tokio::time::timeout(Duration::from_millis(200), ended).await;
    }
}

/// Sets `stop` once the daemon is stopping, checking every 200 ms until the
/// run drops its flag.
fn stop_when_stopping(stop: &Arc<AtomicBool>) {
    let weak = Arc::downgrade(stop);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        loop {
            tick.tick().await;
            let Some(stop) = weak.upgrade() else { return };
            if stopping() {
                stop.store(true, Ordering::SeqCst);
                return;
            }
        }
    });
}

/// `indexPendingProject(root)`. An error is a refusal or a registry write
/// that failed; the caller logs it.
pub async fn index_pending_project(ctx: Ctx, root: String) -> Result<()> {
    if crate::walk::watch::control::background_embedding_refusal(&ctx.home).is_some() {
        return Ok(());
    }
    // `shutdownAbortControllers`: a pause or shutdown that comes while it
    // waits for its project lock ends it with KeyedMutex's `Aborted`.
    let request = ops::request();
    let run = Run::enter(request.stop().clone());
    let stop = run.stop.clone();
    stop_when_stopping(&stop);
    let _lock = request.project_lock(&root).await.map_err(|refusal| anyhow!(refusal))?;
    let _op = request.admit("index-pending").await.map_err(|refusal| anyhow!(refusal))?;
    if stopping() || ctx.slot.get().is_none() {
        return Ok(());
    }
    let current = get_project_raw(&ctx.home, &root)?;
    if current.as_ref().and_then(pending_root).is_none() {
        return Ok(());
    }
    let name = basename(&root).to_string();
    let start = Instant::now();
    eprintln!("[daemon] indexPendingProject start: {name} ({root})");
    let outcome = sync_and_stamp(&ctx, &root, &name, start, &stop).await;
    let answer = match outcome {
        Ok(()) => Ok(()),
        Err(e) => failed(&ctx, &root, &name, start, &stop, e),
    };
    // The `finally` block: the forced index check, then the watcher.
    crate::write::index_check::resume(ctx.projects.store_dir());
    if !stopping() {
        let (projects, r) = (ctx.projects.clone(), root.clone());
        let watched = tokio::task::spawn_blocking(move || projects.watch_if_wanted(&r)).await;
        if let Err(e) = watched.map_err(|e| anyhow!("{e}")).and_then(|w| w) {
            eprintln!("[daemon] Failed to re-watch {name}: {e:#}");
        }
    }
    drop(run);
    answer
}

/// The `try` block: unwatch, the full sync, then the stamp, or `pending`
/// and a retry after a degraded sync.
async fn sync_and_stamp(ctx: &Ctx, root: &str, name: &str, start: Instant, stop: &Arc<AtomicBool>) -> Result<()> {
    let job = Reindex {
        root: root.to_string(),
        reset: false,
        dry_run: false,
        rewatch: false,
        shared_lease: true,
        stop: stop.clone(),
        on_progress: Box::new(|_| crate::daemon::control::idle::touch()),
    };
    let (projects, slot, handle) = (ctx.projects.clone(), ctx.slot.clone(), tokio::runtime::Handle::current());
    let synced: Synced = tokio::task::spawn_blocking(move || {
        let synced = reindex_one(&projects, job);
        slot.after_commit(&handle);
        synced
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;
    let r = &synced.result;
    if let Some(mut project) = get_project_raw(&ctx.home, root)? {
        if r.degraded {
            project.insert("status".into(), json!("pending"));
            schedule_retry(ctx, root);
            register_project(&ctx.home, &project)?;
        } else {
            clear_retry(root);
            let embed_mode = crate::daemon::commands::projects::startup::active_config()
                .and_then(|c| c.get("embedMode").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            stamp_project_full_sync(
                &ctx.home,
                &FullSyncStamp {
                    root: root.to_string(),
                    name: project.get("name").and_then(Value::as_str).map(str::to_string),
                    generation: ctx.generation.clone(),
                    embed_mode,
                    chunk_count: synced.chunk_count.unwrap_or(0.0),
                    chunker_version: crate::generation::CHUNKER_VERSION as f64,
                    indexed_at: None,
                    expected_fingerprint: Some(synced.expectation.embedding_fingerprint.clone()),
                    expected_rebuild_id: Some(synced.expectation.rebuild_id.clone()),
                },
            )?;
        }
    }
    eprintln!(
        "[daemon] indexPendingProject done: {name} \u{2014} {} files, {} chunks, {}ms",
        r.processed,
        r.indexed,
        start.elapsed().as_millis()
    );
    Ok(())
}

/// The `catch` block: a stop leaves the status alone; any other failure
/// marks the project `error`, unless the registry refused the write, and
/// schedules a retry.
fn failed(ctx: &Ctx, root: &str, name: &str, start: Instant, stop: &AtomicBool, e: anyhow::Error) -> Result<()> {
    let ms = start.elapsed().as_millis();
    if stop.load(Ordering::SeqCst) || stopping() {
        let status = get_project(&ctx.home, root)?.and_then(|p| p.status);
        eprintln!(
            "[daemon] indexPendingProject stopped for {name} after {ms}ms; status left {}",
            status.as_deref().unwrap_or("unregistered")
        );
        return Ok(());
    }
    eprintln!("[daemon] indexPendingProject failed for {name} after {ms}ms: {e:#}");
    if e.downcast_ref::<RegistryConflict>().is_some() {
        return Ok(());
    }
    // The retry comes first, so a registry that refuses the `error` mark
    // cannot leave the project with no retry until the next start.
    let marked = match get_project_raw(&ctx.home, root) {
        Ok(None) => return Ok(()),
        Ok(Some(mut project)) => {
            project.insert("status".into(), json!("error"));
            schedule_retry(ctx, root);
            register_project(&ctx.home, &project)
        }
        Err(read) => {
            schedule_retry(ctx, root);
            Err(read)
        }
    };
    if let Err(write) = marked {
        eprintln!("[daemon] indexPendingProject could not mark {name} error: {write:#}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
