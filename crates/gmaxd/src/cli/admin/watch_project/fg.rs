//! The per-project watcher in the foreground (`src/commands/watch.ts`,
//! "Per-project foreground mode", with `startWatcher` in
//! `src/lib/index/watcher.ts`): the `[watch:<name>]` lines on stdout, the
//! entry in the watcher store, an initial sync when the root has no rows,
//! then the watcher loop (`walk::watch::cli::run`) over the real processor
//! in its standalone mode, a heartbeat every 60 s and the idle stop.
//!
//! Differs from Node: the watcher loop's own stderr lines (`subscribed`,
//! the catch-up summary, `stopped after`) are gmaxd's; `watcherMode` is
//! `recovering` while the recovery evidence asks for a reconcile and
//! `native` otherwise, with no coverage-gap reason; the first heartbeat is
//! written when the first catch-up has begun, where Node's follows
//! `File watcher active` at once.

use crate::cli::home::global_root;
use crate::cli::out::{error, log};
use crate::daemon::watcher_store::WatcherStore;
use crate::daemon::watcher_store::standalone::{Entry, Health, index_state};
use crate::walk::watch::cli::{self as watch, StoreEvent, WatchObserver};
use crate::walk::watch::queue::Progress;
use crate::walk::watch::recovery::{ScanOutcome, WatcherRecoveryState};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
struct State {
    recovery: Option<WatcherRecoveryState>,
    progress: Progress,
    catchup_running: bool,
    scan_healthy: bool,
    ingestion_degraded: bool,
    degraded_repair_queued: bool,
    terminal: HashSet<String>,
    /// The watch command's `degraded` and `degradedErrors`.
    degraded: bool,
    degraded_errors: usize,
    subscribed: bool,
    heartbeat_due: bool,
}

/// What the loop, the processor's `onReindex` and the ticker share.
struct Watch {
    name: String,
    store: WatcherStore,
    entry: Mutex<Entry>,
    state: Mutex<State>,
    last_activity: Mutex<Instant>,
}

impl Watch {
    fn status_of(&self, s: &State) -> (&'static str, Option<String>) {
        if s.degraded { ("degraded", Some(format!("{} incomplete scan path(s)", s.degraded_errors))) } else { ("watching", None) }
    }

    fn update(&self, status: &str, last_reindex: Option<f64>, last_error: Option<String>) {
        let mut e = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = self.store.update_standalone(&mut e, status, last_reindex, last_error) {
            error(&format!("[watch:{}] watcher store write failed: {err:#}", self.name));
        }
    }

    /// `onHealthChange(complete, errors)`.
    fn health_change(&self, s: &mut State, complete: bool, errors: usize) {
        s.degraded = !complete;
        s.degraded_errors = errors;
        let (status, err) = if complete { ("watching", None) } else { ("degraded", Some(format!("{errors} incomplete scan path(s)"))) };
        self.update(status, None, err);
    }

    fn report_healthy_if_settled(&self, s: &mut State) {
        if s.scan_healthy && !s.ingestion_degraded && s.terminal.is_empty() && s.progress.pending_files == 0 {
            self.health_change(s, true, 0);
        }
    }

    fn health(s: &State, closing: bool) -> Option<Health> {
        let recovery = s.recovery.clone()?;
        let p = &s.progress;
        let degraded = !s.scan_healthy || s.ingestion_degraded || !s.terminal.is_empty();
        Some(Health {
            indexing: p.processing || p.pending_files > 0,
            pending_files: p.pending_files,
            queue: p.queue.clone(),
            failed_files: s.terminal.len().max(p.failed_files),
            degraded,
            watcher_mode: if closing {
                None
            } else if recovery.reconciliation_needed {
                Some("recovering")
            } else {
                Some("native")
            },
            watcher_reason: None,
            catchup_running: s.catchup_running,
            recovery,
        })
    }

    /// `heartbeat(process.pid, watcher.health)`.
    fn heartbeat(&self, s: &State) {
        let Some(h) = Self::health(s, false) else { return };
        let mut e = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(err) = self.store.heartbeat_standalone(&mut e, index_state(&h)) {
            error(&format!("[watch:{}] watcher store write failed: {err:#}", self.name));
        }
    }

    /// The processor's `onReindex`.
    fn reindexed(&self, files: usize, ms: u64) {
        log(&format!("[watch:{}] Reindexed {files} file{} ({:.1}s)", self.name, if files != 1 { "s" } else { "" }, ms as f64 / 1000.0));
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (status, err) = self.status_of(&s);
        self.update(status, Some(now_ms()), err);
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `startWatcher`'s callbacks as the watcher loop reports them.
struct Observer(Arc<Watch>);

impl WatchObserver for Observer {
    fn batch(&self, _line: serde_json::Value) {}

    fn catchup_started(&self) {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        s.catchup_running = true;
    }

    fn catchup_finished(&self, _outcome: ScanOutcome, _started_ms: u64, _ended_ms: u64) {}

    fn catchup_settled(&self) {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner()).catchup_running = false;
    }

    fn watcher_error(&self) {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        s.scan_healthy = false;
        self.0.health_change(&mut s, false, 1);
    }

    fn publish(&self, recovery: WatcherRecoveryState, progress: Progress) {
        let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        s.recovery = Some(recovery);
        s.progress = progress;
        if s.heartbeat_due && s.catchup_running {
            s.heartbeat_due = false;
            self.0.heartbeat(&s);
        }
    }

    fn store(&self, events: Vec<StoreEvent>) {
        let w = &self.0;
        let mut s = w.state.lock().unwrap_or_else(|e| e.into_inner());
        for event in events {
            match event {
                StoreEvent::Subscribed { .. } if !s.subscribed => {
                    s.subscribed = true;
                    s.heartbeat_due = true;
                    log(&format!("[watch:{}] File watcher active", w.name));
                }
                StoreEvent::Scanned { complete: false, errors } => {
                    s.scan_healthy = false;
                    w.health_change(&mut s, false, errors);
                }
                StoreEvent::Scanned { complete: true, .. } => {
                    s.scan_healthy = true;
                    if s.ingestion_degraded && s.progress.pending_files > 0 {
                        s.degraded_repair_queued = true;
                    }
                    w.report_healthy_if_settled(&mut s);
                }
                StoreEvent::BatchSettled { pending } => {
                    s.progress.pending_files = pending;
                    w.report_healthy_if_settled(&mut s);
                }
                StoreEvent::TerminalFailure(p) => {
                    s.terminal.insert(p);
                    let n = s.terminal.len();
                    w.health_change(&mut s, false, n);
                }
                StoreEvent::PathSuccess(p) => {
                    s.terminal.remove(&p);
                    if s.degraded_repair_queued && s.terminal.is_empty() && s.progress.pending_files == 0 {
                        s.ingestion_degraded = false;
                        s.degraded_repair_queued = false;
                    }
                    w.report_healthy_if_settled(&mut s);
                }
                _ => {}
            }
        }
    }
}

pub fn run(root: &str, name: &str, idle_timeout: bool) -> i32 {
    match watch_root(root, name, idle_timeout) {
        Ok(code) => code,
        Err(e) => {
            error(&format!("Error: {e:#}"));
            1
        }
    }
}

fn watch_root(root: &str, name: &str, idle_timeout: bool) -> anyhow::Result<i32> {
    let home = global_root();
    let paths = crate::cli::project::ensure_project_paths(root);
    // SAFETY: set before any other thread of this process starts.
    unsafe { std::env::set_var("GMAX_PROJECT_ROOT", &paths.root) };
    log(&format!("[watch:{name}] Starting..."));
    let store = WatcherStore::open(&home)?;
    let mut entry = Entry::new(std::process::id() as f64, root, now_ms(), "syncing");
    store.register_standalone(&mut entry)?;
    watch::install_stop_handler();

    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let indexed = {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let db = crate::write::table::WriteTable::connect(&paths.lancedb_dir).await?;
            let table = db.ensure_table().await?;
            anyhow::Ok(table.count_rows(Some(crate::write::table::path_starts_with(&prefix))).await? > 0)
        })?
    };
    let (mut degraded, mut degraded_errors, mut scan_errors, mut failed_files) = (false, 0, 0, 0);
    if !indexed {
        log(&format!("[watch:{name}] No index found for {root}, running initial sync..."));
        let progress = Arc::new(Mutex::new(crate::cli::admin::index_local::Progress::new(root)));
        let synced = crate::cli::admin::index_local::local_sync(root, false, false, None, progress)?;
        if synced.result.degraded {
            degraded = true;
            (scan_errors, failed_files) = (synced.result.scan_errors, synced.result.failed_files);
            degraded_errors = scan_errors + failed_files;
            crate::cli::out::warn(&format!(
                "[watch:{name}] Initial sync incomplete: {scan_errors} scan error(s), {failed_files} file failure(s). Preserving pending registry state."
            ));
        } else {
            crate::cli::admin::index_local::stamp(root, name, &synced, crate::generation::CHUNKER_VERSION as f64)?;
            log(&format!("[watch:{name}] Initial sync complete."));
        }
    }

    let watch = Arc::new(Watch {
        name: name.to_string(),
        store,
        entry: Mutex::new(entry),
        state: Mutex::new(State {
            scan_healthy: scan_errors == 0,
            ingestion_degraded: failed_files > 0,
            degraded,
            degraded_errors,
            ..Default::default()
        }),
        last_activity: Mutex::new(Instant::now()),
    });
    {
        let s = watch.state.lock().unwrap_or_else(|e| e.into_inner());
        let (status, err) = watch.status_of(&s);
        watch.update(status, None, err);
    }

    let meta = crate::index::cli::open_meta(&crate::walk::node_path::join(&paths.cache_dir, "meta.lmdb"))?;
    let policy = Rc::new(crate::walk::policy::ProjectFilePolicy::new(root));
    let threads = crate::embed::onnx_threads(std::env::var("GMAX_ONNX_THREADS").ok().as_deref());
    // The configured tier's model, with the MLX sidecar first for an embed
    // mode other than `cpu`, as the in-process sync and Node's worker embed.
    let config = crate::generation::config::read_global_config(&home);
    crate::index::pool::set_dense(&config);
    let worker = crate::index::pool::PoolWorker::new(crate::cli::embed_local::shared_embedder(threads)?);
    let embeds = crate::cli::embed_local::sync_generation(&config).unwrap_or_else(crate::generation::embedder_generation);
    let mark = crate::generation::configured_mark_for(&home, &embeds)?;
    let generation = Some(crate::generation::project::ProjectGeneration { home: crate::generation::default_home(), generation: embeds });
    let mut proc = crate::index::processor::IndexProcessor::new(policy.clone(), &paths.lancedb_dir, worker, Box::new(meta), generation, Some(mark))?;
    let on_reindex = watch.clone();
    proc.set_standalone(Box::new(move |files, ms| on_reindex.reindexed(files, ms)));

    let ticker = {
        let watch = watch.clone();
        std::thread::spawn(move || {
            let mut last_tick = Instant::now();
            while !watch::SIGNALLED.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(200));
                if last_tick.elapsed() < IDLE_CHECK_INTERVAL {
                    continue;
                }
                last_tick = Instant::now();
                watch.heartbeat(&watch.state.lock().unwrap_or_else(|e| e.into_inner()));
                let idle = watch.last_activity.lock().unwrap_or_else(|e| e.into_inner()).elapsed();
                if idle_timeout && idle > IDLE_TIMEOUT {
                    log(&format!("[watch:{}] Idle for 30 minutes, shutting down", watch.name));
                    watch::SIGNALLED.store(true, Ordering::SeqCst);
                }
            }
        })
    };
    let outcome = watch::run(root, policy, &mut proc, &watch::SIGNALLED, &Observer(watch.clone()));
    watch::SIGNALLED.store(true, Ordering::SeqCst);
    let _ = ticker.join();
    let closed = proc.close();
    watch.store.unregister_standalone(root);
    outcome.and(closed)?;
    Ok(0)
}
