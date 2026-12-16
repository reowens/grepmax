//! `index`: `Daemon.indexProject` and `reindexOneProject`. The project's
//! watcher stops, a full sync runs on its own blocking thread and runtime
//! under a shared store lease, the watcher comes back if something wants it,
//! and a clean full sync stamps the registry entry.

use super::{Ctx, ops};
use crate::daemon::projects::Projects;
use crate::daemon::{done, progress};
use crate::generation::project::ProjectGeneration;
use crate::generation::registry::{FullSyncStamp, get_project, get_project_raw, stamp_project_full_sync};
use crate::index::sync::{SyncOptions, SyncProgress, SyncResult, initial_sync_shared};
use crate::index::pool::PoolWorker;
use crate::lease::{Options, StoreLease};
use crate::walk::node_path::{basename, resolve};
use crate::write::table::{WriteTable, path_starts_with};
use anyhow::Result;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

pub type OnProgress = Box<dyn Fn(&SyncProgress) + Send + Sync>;

/// `initialSync`'s `registryExpectation`: the entry's fingerprint and rebuild
/// id as the sync found them, `null` when absent.
#[derive(Debug, Clone, Default)]
pub struct Expectation {
    pub embedding_fingerprint: Option<String>,
    pub rebuild_id: Option<String>,
}

pub struct Synced {
    pub result: SyncResult,
    pub expectation: Expectation,
    /// `countRowsForPath(root/)` after a full sync that wrote and was not
    /// degraded.
    pub chunk_count: Option<f64>,
}

/// What 1 project's reindex needs.
pub struct Reindex {
    pub root: String,
    pub reset: bool,
    pub dry_run: bool,
    /// `rewatch`: watch the root again afterwards if something wants it.
    pub rewatch: bool,
    /// Whether the sync takes its own shared store lease; false when the
    /// caller already holds the exclusive one (`repair-v2`).
    pub shared_lease: bool,
    pub stop: Arc<AtomicBool>,
    pub on_progress: OnProgress,
}

/// `reindexOneProject`, on a blocking thread: unwatch, the full sync, then
/// the watcher back whatever the outcome.
pub fn reindex_one(projects: &Projects, job: Reindex) -> Result<Synced> {
    projects.unwatch(&job.root)?;
    let root = job.root.clone();
    let rewatch = job.rewatch;
    let outcome = run_sync(projects, job);
    if rewatch && let Err(e) = projects.watch_if_wanted(&root) {
        eprintln!("[daemon] Failed to re-watch {}: {e:#}", basename(&root));
    }
    outcome
}

fn run_sync(projects: &Projects, job: Reindex) -> Result<Synced> {
    let resolved = resolve(&job.root);
    let entry = get_project_raw(projects.home(), &resolved)?;
    let field = |k: &str| entry.as_ref().and_then(|e| e.get(k)).and_then(Value::as_str).map(str::to_string);
    let expectation = Expectation { embedding_fingerprint: field("embeddingFingerprint"), rebuild_id: field("rebuildId") };
    let store = projects.store_dir().to_string();
    std::fs::create_dir_all(&store)?;
    let mark = projects.generation_mark()?;
    let pool = crate::index::pool::installed();
    let options = SyncOptions {
        project_root: job.root.clone(),
        reset: job.reset,
        dry_run: job.dry_run,
        generation: ProjectGeneration::for_mark(Some(&mark)),
        generation_mark: Some(mark),
        on_progress: Some(job.on_progress),
        stop: Some(job.stop),
        concurrency: pool.as_ref().map_or(1, |p| p.limits().window),
        timers: false,
        start_pool: None,
    };
    let mut lease =
        if job.shared_lease { Some(StoreLease::acquire_shared(Options::new(&store).role("gmaxd index"))?) } else { None };
    let outcome = (|| {
        let mut meta = projects.meta()?;
        let worker = Arc::new(PoolWorker { pool, embedder: projects.embedder() });
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        rt.block_on(async {
            let db = WriteTable::connect(&store).await?;
            let result = initial_sync_shared(&db, &mut meta, worker, &options).await?;
            let chunk_count = if !options.dry_run && !result.degraded {
                let table = db.ensure_table().await?;
                Some(table.count_rows(Some(path_starts_with(&crate::walk::node_path::with_sep(&resolved)))).await? as f64)
            } else {
                None
            };
            Ok::<_, anyhow::Error>(Synced { result, expectation, chunk_count })
        })
    })();
    let released = lease.as_mut().map_or(Ok(()), StoreLease::release);
    let synced = outcome?;
    released?;
    Ok(synced)
}

/// `readGlobalConfig().embedMode`, defaulted by platform.
pub fn embed_mode(ctx: &Ctx) -> String {
    crate::walk::config::read_global_config(&ctx.home)
        .get("embedMode")
        .and_then(Value::as_str)
        .unwrap_or("cpu")
        .to_string()
}

/// Sets `stop` once the client has gone (Node's abort on the socket's
/// `close`), checking every 200 ms until the operation drops its sender.
pub fn stop_on_close(tx: WeakUnboundedSender<Value>, stop: Arc<AtomicBool>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        loop {
            tick.tick().await;
            let Some(tx) = tx.upgrade() else { return };
            if tx.is_closed() {
                stop.store(true, Ordering::SeqCst);
                return;
            }
        }
    });
}

/// The `index` stream: `withProjectLock`, the shared `index-project`
/// operation, the reindex with progress at most every 100 ms, the stamp,
/// then the `done` line. A pause that begins before the lock comes answers
/// `Aborted`, as `KeyedMutex` does.
pub async fn index_project(ctx: Ctx, root: String, reset: bool, dry_run: bool, tx: UnboundedSender<Value>) {
    let request = ops::request();
    let stop = request.stop().clone();
    stop_on_close(tx.downgrade(), stop.clone());
    let _lock = match request.project_lock(&root).await {
        Ok(lock) => lock,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    let _op = match request.admit("index-project").await {
        Ok(op) => op,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    if ctx.slot.get().is_none() {
        let _ = tx.send(done(json!({"ok": false, "error": "daemon resources not ready"})));
        return;
    }
    let last: Mutex<Option<Instant>> = Mutex::new(None);
    let ptx = tx.clone();
    let on_progress: OnProgress = Box::new(move |info| {
        crate::daemon::control::idle::touch();
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
        let _ = ptx.send(progress(json!({
            "processed": info.processed,
            "indexed": info.indexed,
            "total": info.total,
            "filePath": info.file_path,
        })));
    });
    let job = Reindex { root: root.clone(), reset, dry_run, rewatch: true, shared_lease: true, stop, on_progress };
    let projects = ctx.projects.clone();
    let finish_ctx = ctx.clone();
    let finish_root = root.clone();
    let handle = tokio::runtime::Handle::current();
    let synced = tokio::task::spawn_blocking(move || {
        let synced = reindex_one(&projects, job);
        if !dry_run {
            finish_ctx.slot.after_commit(&handle);
        }
        finish(&finish_ctx, &finish_root, reset, synced?)
    })
    .await
    .map_err(|e| anyhow::anyhow!("{e}"))
    .and_then(|r| r);
    let answer = match synced {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[daemon] indexProject failed for {}: {e:#}", basename(&root));
            json!({"ok": false, "error": format!("{e:#}")})
        }
    };
    let _ = tx.send(done(answer));
    crate::write::index_check::resume(ctx.projects.store_dir());
}

/// The stamp after a clean full sync, then the `done` fields.
fn finish(ctx: &Ctx, root: &str, reset: bool, s: Synced) -> Result<Value> {
    if let Some(chunk_count) = s.chunk_count {
        let project = get_project(&ctx.home, root)?;
        let first_index = project.as_ref().is_some_and(|p| p.status.as_deref() == Some("registered"));
        let chunker_version = if reset || first_index {
            crate::generation::CHUNKER_VERSION as f64
        } else {
            project.and_then(|p| p.chunker_version).unwrap_or(1.0)
        };
        stamp_project_full_sync(
            &ctx.home,
            &FullSyncStamp {
                root: root.to_string(),
                name: None,
                generation: ctx.generation.clone(),
                embed_mode: embed_mode(ctx),
                chunk_count,
                chunker_version,
                indexed_at: None,
                expected_fingerprint: Some(s.expectation.embedding_fingerprint),
                expected_rebuild_id: Some(s.expectation.rebuild_id),
            },
        )?;
        // The pre-stamp rewatch skipped this root while it was still registered.
        if first_index && let Err(e) = ctx.projects.watch_if_wanted(root) {
            eprintln!("[daemon] Failed to watch after first index: {e:#}");
        }
    }
    let r = &s.result;
    Ok(json!({
        "ok": true,
        "processed": r.processed,
        "indexed": r.indexed,
        "total": r.processed,
        "failedFiles": r.failed_files,
        "degraded": r.degraded,
        "scanErrors": r.scan_errors,
        "embeddingFingerprint": ctx.generation.fingerprint,
    }))
}
