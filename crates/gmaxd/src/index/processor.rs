//! The real [`FileProcessor`]: `processOne` in `batch-processor.ts`
//! (`ProjectBatchProcessor.processBatch`) with the worker in process. It
//! classifies, takes the cache and mtime fast paths, reads the file's stored
//! rows, runs the worker with their reuse keys, keeps the stored rows it can
//! and classifies again before the result may be written. `write` makes 1
//! `writeRows` call for every file the queue commits together, then the meta
//! puts and deletes, as `writeSettled` and the end of `processBatch` do.
//!
//! The processor holds a shared store lease from `new` until it is dropped,
//! as `VectorDB.getLease` holds one for the life of the process.
//!
//! The queue calls [`FileProcessor::process_one_controlled`]: the worker
//! embeds until the batch's control reports an abort (the watchdog, the
//! maintenance grace or a cancel), and every step `processOne` would throw
//! from answers [`FileOutcome::Failed`], so the queue defers an aborted file
//! with its cancellation reason and retries any other, as `processOne`'s
//! `catch` does. Refusing the remote-embedding route is the queue's. Node's
//! remote path (`backgroundEmbeddingClient`) is not ported. A worker failure
//! is a retry, as Node's is while its pool is healthy; there is no pool to
//! fall unhealthy.

use super::coherence::{
    CURRENT_META_HASH_VERSION, Reconciliation, is_file_cached, is_meta_entry_cache_current, is_off_generation,
    reconcile_meta_entry,
};
use super::sync::distinct_paths_for_prefix;
use super::meta_port::{DocStatusRefresh, MetaEntry, MetaStore};
use super::worker::{FileResult, Worker, WorkerError, snapshot_mtime_ms};
use crate::generation::project::{CachedTarget, ProjectGeneration};
use crate::generation::registry::{get_project_raw, iso_now, register_project};
use crate::lease::{Options, StoreLease};
use crate::markdown::refresh::refresh_markdown_doc_status;
use crate::walk::content::{SnapshotError, mtime_ms, read_file_snapshot};
use crate::walk::node_path::basename;
use crate::walk::policy::{FileStatus, ProjectFilePolicy};
use crate::walk::walker::WalkState;
use crate::walk::watch::cli::{Visit, WatchProcessor};
use crate::walk::watch::control::BatchControl;
use crate::walk::watch::queue::{Begun, FileEvent, FileOutcome, FileProcessor, Recheck, WriteError, bench_timing};
use crate::write::rows::{RowWrite, StoredFileRows, apply_reused_embeddings, keep_stored_rows, write_rows};
use crate::write::table::{WriteTable, path_starts_with};
use anyhow::Result;
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

/// A file's result as the queue carries it: the meta entry to put and, for
/// a full rewrite, the rows to write, taken by the `write` that commits it.
#[derive(Debug)]
pub struct Pending {
    pub entry: MetaEntry,
    pub rows: RefCell<Option<RowWrite>>,
}

pub type PendingMeta = Rc<Pending>;

fn pending(entry: MetaEntry, rows: Option<RowWrite>) -> PendingMeta {
    Rc::new(Pending { entry, rows: RefCell::new(rows) })
}

/// What `processOne` carries past `pool.processFile`.
struct Prepared {
    cached: Option<MetaEntry>,
    stored: Option<StoredFileRows>,
    force_reprocess: bool,
    cache_current: bool,
    /// `fileStart`.
    started: Instant,
}

impl Prepared {
    fn lookup_stored_rows(&mut self, path: &str, db: &WriteTable, rt: &tokio::runtime::Handle) -> Option<HashSet<String>> {
        // A forced reprocess is a repair and cannot trust what is stored.
        if !self.force_reprocess && self.cached.as_ref().is_some_and(|c| c.has_vectors != Some(false) && !c.hash.is_empty()) {
            match rt.block_on(db.get_stored_rows(path)) {
                Ok(stored) => self.stored = Some(stored),
                Err(e) => eprintln!("[gmaxd] stored row lookup failed for {path}: {e:#}"),
            }
        }
        self.started = Instant::now();
        self.stored.as_ref().filter(|s| !s.embeddings.is_empty()).map(|s| s.embeddings.keys().cloned().collect())
    }
}

/// `isLanceCorruptionError`.
static LANCE_CORRUPTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Not found:.*\.lance(?:[^a-z]|$)").unwrap());

pub struct IndexProcessor<W: Worker> {
    policy: Rc<ProjectFilePolicy>,
    worker: W,
    /// The worker as batches run it on other threads, when it can be.
    shared: Option<Arc<dyn Worker + Send + Sync>>,
    meta: Box<dyn MetaStore>,
    db: Arc<WriteTable>,
    rt: tokio::runtime::Runtime,
    lease: StoreLease,
    store_dir: String,
    /// `migrationTarget()`, from the registry when a generation is given.
    target: Option<CachedTarget>,
    /// The catch-up's target, read once as `reconcileProject`'s caller does.
    catchup_target: Option<String>,
    /// `embeddingGenerationMark(pool.generation)`.
    generation_mark: Option<String>,
    /// Called after each committed write (rows, then meta).
    on_commit: Option<Box<dyn FnMut()>>,
    /// `vectorPaths` of the catch-up in progress (`reconcileProject`).
    catchup_vectors: HashSet<String>,
    /// `cachedPaths` of the catch-up in progress, in key order.
    catchup_cached: Vec<String>,
    /// The catch-up's misses logged so far (`debugSamples`).
    catchup_misses: usize,
    /// The daemon's registry, whose entry for the root `onReindex` rewrites.
    registry_home: Option<PathBuf>,
    /// A per-project watcher's `onReindex` (`gmax watch`): set, the catch-up
    /// is `startWatcher`'s, whose visit queues every walked file.
    standalone: Option<Box<dyn Fn(usize, u64)>>,
}

impl<W: Worker> IndexProcessor<W> {
    pub fn new(
        policy: Rc<ProjectFilePolicy>,
        store_dir: &str,
        worker: W,
        meta: Box<dyn MetaStore>,
        generation: Option<ProjectGeneration>,
        generation_mark: Option<String>,
    ) -> Result<Self> {
        std::fs::create_dir_all(store_dir)?;
        let mut lease = StoreLease::acquire_shared(Options::new(store_dir).role("gmaxd"))?;
        let opened = (|| {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
            let db = rt.block_on(WriteTable::connect(store_dir))?;
            Ok::<_, anyhow::Error>((rt, db))
        })();
        let (rt, db) = match opened {
            Ok(v) => v,
            Err(e) => {
                let _ = lease.release();
                return Err(e);
            }
        };
        let target = generation.map(|g| CachedTarget::new(g, &policy.project_root));
        Ok(IndexProcessor {
            policy,
            shared: worker.shared(),
            worker,
            meta,
            db: Arc::new(db),
            rt,
            lease,
            store_dir: store_dir.to_string(),
            target,
            catchup_target: None,
            generation_mark,
            on_commit: None,
            catchup_vectors: HashSet::new(),
            catchup_cached: Vec::new(),
            catchup_misses: 0,
            registry_home: None,
            standalone: None,
        })
    }

    /// Runs `f` after every committed write.
    pub fn set_on_commit(&mut self, f: Box<dyn FnMut()>) {
        self.on_commit = Some(f);
    }

    /// After each reindex, the root's entry in `home`'s registry gets the
    /// time and the row count, as `WatcherManager`'s `onReindex` writes it.
    pub fn set_registry_home(&mut self, home: PathBuf) {
        self.registry_home = Some(home);
    }

    /// Runs as a per-project watcher's processor, `on_reindex` its
    /// `onReindex`.
    pub fn set_standalone(&mut self, on_reindex: Box<dyn Fn(usize, u64)>) {
        self.standalone = Some(on_reindex);
    }

    pub fn meta(&self) -> &dyn MetaStore {
        self.meta.as_ref()
    }

    pub fn table(&self) -> &WriteTable {
        &self.db
    }

    pub fn block_on<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    /// Releases the store lease now rather than at drop.
    pub fn close(mut self) -> Result<()> {
        self.lease.release()
    }

    fn root(&self) -> &str {
        &self.policy.project_root
    }

    /// `migrationTarget()`: the mark every file must carry while this
    /// project migrates, else `None`.
    fn migration_target(&mut self) -> Result<Option<String>> {
        match self.target.as_mut() {
            Some(t) => t.get(),
            None => Ok(None),
        }
    }

    /// `processOne`'s catch for an error before the worker's result. Under
    /// the queue's control the abort is tested first, as the catch does: an
    /// aborted batch defers even a missing file, and any other error is
    /// [`FileOutcome::Failed`], which the queue logs and retries.
    fn failed(&self, abs_path: &str, error: &str, not_found: bool, control: Option<&BatchControl>) -> FileOutcome<PendingMeta> {
        match control {
            Some(c) if not_found && c.aborted().is_none() => FileOutcome::PureDelete,
            // `isEmbeddingBackendUnavailable(err)`: the file waits for the
            // backend and dispatch stops.
            Some(c) if c.aborted().is_none() && crate::embed::mlx::backend_unavailable(error) => {
                FileOutcome::Defer { reason: "embedding-backend-unavailable", stop: true, backend_unavailable: true }
            }
            Some(_) => FileOutcome::Failed(error.to_string()),
            None if not_found => FileOutcome::PureDelete,
            None => {
                eprintln!("[gmaxd] Failed to process {abs_path}: {error}");
                FileOutcome::Retry
            }
        }
    }

    fn snapshot_failed(&self, abs_path: &str, e: SnapshotError, control: Option<&BatchControl>) -> FileOutcome<PendingMeta> {
        let not_found = matches!(&e, SnapshotError::Io(io) if io.kind() == std::io::ErrorKind::NotFound);
        self.failed(abs_path, &e.to_string(), not_found, control)
    }

    /// `processOne`; `control` is the batch's when the queue calls.
    fn process(
        &mut self,
        abs_path: &str,
        event: FileEvent,
        force: bool,
        disk_critical: bool,
        control: Option<&BatchControl>,
    ) -> FileOutcome<PendingMeta> {
        let mut prepared = match self.prepare(abs_path, event, force, disk_critical, control) {
            Ok(p) => p,
            Err(outcome) => return outcome,
        };
        let stop = || control.is_some_and(|c| c.aborted().is_some());
        let keys = prepared.lookup_stored_rows(abs_path, &self.db, self.rt.handle());
        let result = self.worker.process_file_until(abs_path, &self.policy.project_root, keys.as_ref(), &stop);
        self.complete(abs_path, prepared, result, control)
    }

    /// `processOne` up to `pool.processFile`: the classify, the cache and
    /// mtime fast paths. `Err` is the file's outcome when it never reaches
    /// the worker.
    fn prepare(
        &mut self,
        abs_path: &str,
        event: FileEvent,
        force: bool,
        disk_critical: bool,
        control: Option<&BatchControl>,
    ) -> Result<Prepared, FileOutcome<PendingMeta>> {
        let stats = match self.policy.classify_file(abs_path) {
            FileStatus::Error { error, .. } => {
                eprintln!("[gmaxd] Policy could not classify {abs_path}: {error}");
                return Err(FileOutcome::Retry);
            }
            FileStatus::Excluded(_) | FileStatus::Missing => {
                return Err(if event == FileEvent::Unlink || self.meta.get(abs_path).is_some() {
                    FileOutcome::PureDelete
                } else {
                    FileOutcome::Unchanged
                });
            }
            FileStatus::Indexable(stats) => stats,
        };
        if disk_critical {
            return Err(FileOutcome::Defer { reason: "disk-pressure", stop: false, backend_unavailable: false });
        }
        // Node reads the target at the start of each batch, and a registry
        // it cannot read fails the batch, which retries.
        let target = match self.migration_target() {
            Ok(t) => t,
            Err(e) => return Err(self.failed(abs_path, &format!("{e:#}"), false, control)),
        };
        let target = target.as_deref();
        let cached = self.meta.get(abs_path);
        let force_reprocess = force || is_off_generation(cached.as_ref(), target);
        let cache_current = is_meta_entry_cache_current(cached.as_ref(), target);
        let (stat_mtime, stat_size) = (mtime_ms(&stats), stats.len());
        if !force_reprocess && cache_current && is_file_cached(cached.as_ref(), stat_mtime, stat_size) {
            return Err(FileOutcome::Unchanged);
        }

        // Only the mtime changed: verify in process.
        if !force_reprocess
            && let Some(c) = cached.as_ref().filter(|c| {
                c.doc_status_refresh != Some(DocStatusRefresh::Pending) && !c.hash.is_empty() && c.size == stat_size
            })
        {
            let snapshot = match read_file_snapshot(abs_path, Some(self.root())) {
                Ok(s) => s,
                Err(e) => return Err(self.snapshot_failed(abs_path, e, control)),
            };
            let snap_mtime = snapshot_mtime_ms(snapshot.mtime);
            if snapshot.size != stat_size || snap_mtime != stat_mtime {
                return Err(self.failed(abs_path, "File changed after policy classification", false, control));
            }
            if crate::chunk::sha256_hex(&snapshot.buffer) == c.hash {
                let entry = MetaEntry { mtime_ms: snap_mtime, ..c.clone() };
                return Err(FileOutcome::Updated { meta: pending(entry, None), replace: false, reindexed: false });
            }
        }

        Ok(Prepared { cached, stored: None, force_reprocess, cache_current, started: Instant::now() })
    }

    /// `processOne` from the worker's answer on: the reused embeddings, the
    /// kept rows, the log line and the classify before the result may be
    /// written.
    fn complete(
        &mut self,
        abs_path: &str,
        prepared: Prepared,
        result: Result<FileResult, WorkerError>,
        control: Option<&BatchControl>,
    ) -> FileOutcome<PendingMeta> {
        let Prepared { cached, stored, force_reprocess, cache_current, started, .. } = prepared;
        let mut result = match result {
            Ok(r) => r,
            Err(WorkerError::NotFound(m)) => return self.failed(abs_path, &m, true, control),
            Err(WorkerError::Failed(m)) => return self.failed(abs_path, &m, false, control),
        };
        if let Err(e) = apply_reused_embeddings(&mut result.records, &result.reused, stored.as_ref().map(|s| &s.embeddings)) {
            return self.failed(abs_path, &format!("{e:#}"), false, control);
        }
        let vectors = result.records.len();
        let reused: Vec<usize> = result.reused.iter().map(|(i, _)| *i).collect();
        let rows = keep_stored_rows(std::mem::take(&mut result.records), &reused, stored.as_ref().map(|s| s.rows.as_slice()));
        eprintln!(
            "[watch:{}] Embedded {}: {vectors} chunks, {} reused, {} kept ({} moved), {} written ({:.1}s)",
            basename(self.root()),
            basename(abs_path),
            reused.len(),
            rows.kept_ids.len() + rows.patches.len(),
            rows.patches.len(),
            rows.records.len(),
            started.elapsed().as_secs_f64()
        );

        // Never commit a result that no longer describes the path.
        match self.policy.classify_file(abs_path) {
            FileStatus::Error { .. } => return FileOutcome::Retry,
            FileStatus::Excluded(_) | FileStatus::Missing => return FileOutcome::PureDelete,
            FileStatus::Indexable(current) => {
                if mtime_ms(&current) != result.mtime_ms || current.len() != result.size {
                    return FileOutcome::Retry;
                }
            }
        }
        let entry = MetaEntry {
            hash: result.hash.clone(),
            mtime_ms: result.mtime_ms,
            size: result.size,
            hash_version: Some(CURRENT_META_HASH_VERSION),
            has_vectors: Some(vectors > 0),
            doc_status_refresh: None,
            generation: self.generation_mark.clone(),
        };
        if !force_reprocess
            && cache_current
            && cached.as_ref().is_some_and(|c| c.hash == result.hash && c.has_vectors == Some(vectors > 0))
        {
            return FileOutcome::Updated { meta: pending(entry, None), replace: false, reindexed: false };
        }
        if result.should_delete {
            return FileOutcome::Updated { meta: pending(entry, None), replace: true, reindexed: true };
        }
        FileOutcome::Updated { meta: pending(entry, Some(rows)), replace: true, reindexed: true }
    }
}

impl<W: Worker> Drop for IndexProcessor<W> {
    fn drop(&mut self) {
        if !self.lease.released() {
            let _ = self.lease.release();
        }
    }
}

impl<W: Worker + 'static> FileProcessor for IndexProcessor<W> {
    type Meta = PendingMeta;

    fn meta_has(&self, path: &str) -> bool {
        self.meta.get(path).is_some()
    }

    fn process_one(&mut self, abs_path: &str, event: FileEvent, force: bool, disk_critical: bool) -> FileOutcome<PendingMeta> {
        self.process(abs_path, event, force, disk_critical, None)
    }

    fn process_one_controlled(
        &mut self,
        abs_path: &str,
        event: FileEvent,
        force: bool,
        disk_critical: bool,
        control: &BatchControl,
    ) -> FileOutcome<PendingMeta> {
        self.process(abs_path, event, force, disk_critical, Some(control))
    }

    /// Stored row lookup and embedding share the existing worker window.
    /// Policy checks and completion stay on the batch's thread.
    fn begin(&mut self, abs_path: &str, event: FileEvent, force: bool, disk_critical: bool, control: &BatchControl) -> Begun<Self> {
        let Some(worker) = self.shared.clone() else {
            return Begun::Done(self.process(abs_path, event, force, disk_critical, Some(control)));
        };
        let mut prepared = match self.prepare(abs_path, event, force, disk_critical, Some(control)) {
            Ok(p) => p,
            Err(outcome) => return Begun::Done(outcome),
        };
        let (path, root) = (abs_path.to_string(), self.policy.project_root.clone());
        let (db, rt) = (self.db.clone(), self.rt.handle().clone());
        Begun::Work(Box::new(move |control: &BatchControl, live_backlog| {
            let stop = || control.aborted().is_some();
            let lookup_at = bench_timing().then(Instant::now);
            let keys = if stop() { None } else { prepared.lookup_stored_rows(&path, &db, &rt) };
            let lookup_ms = lookup_at.map(|at| at.elapsed().as_millis());
            let result = worker.process_watched_file(&path, &root, keys.as_ref(), live_backlog, &stop);
            if let Some(lookup_ms) = lookup_ms {
                eprintln!(
                    "[watch:{}] bench file {} stored_rows_ms={lookup_ms} worker_ms={}",
                    basename(&root), basename(&path), prepared.started.elapsed().as_millis()
                );
            }
            Box::new(move |p: &mut Self, control: &BatchControl| p.complete(&path, prepared, result, Some(control)))
        }))
    }

    fn recheck(&mut self, path: &str) -> Recheck {
        match self.policy.classify_file(path) {
            FileStatus::Indexable(_) => Recheck::Present,
            FileStatus::Excluded(_) | FileStatus::Missing => Recheck::Gone,
            FileStatus::Error { .. } => Recheck::Error,
        }
    }

    fn write(&mut self, deletes: &[String], meta: &[(String, PendingMeta, bool)], meta_deletes: &[String]) -> Result<(), WriteError> {
        let mut rows = RowWrite::default();
        for (_, m, _) in meta {
            if let Some(r) = m.rows.borrow_mut().take() {
                rows.records.extend(r.records);
                rows.kept_ids.extend(r.kept_ids);
                rows.patches.extend(r.patches);
            }
        }
        let row_at = bench_timing().then(Instant::now);
        if let Err(e) = self.rt.block_on(write_rows(&self.db, rows, deletes)) {
            let msg = format!("{e:#}");
            return Err(if LANCE_CORRUPTION.is_match(&msg) { WriteError::Corruption(msg) } else { WriteError::Other(msg) });
        }
        let meta_at = row_at.map(|_| Instant::now());
        if !meta.is_empty() || !meta_deletes.is_empty() {
            let puts: Vec<_> = meta.iter().map(|(path, pending, replaced)| (path.clone(), pending.entry.clone(), *replaced)).collect();
            self.meta.write_batch(&puts, meta_deletes)
                .map_err(|e| WriteError::Other(format!("MetaCache batch write failed: {e:#}")))?;
        }
        let publish_at = row_at.map(|_| Instant::now());
        if let Some(f) = self.on_commit.as_mut() {
            f();
        }
        if let (Some(row_at), Some(meta_at), Some(publish_at)) = (row_at, meta_at, publish_at) {
            eprintln!(
                "[watch:{}] bench commit puts={} deletes={} rows_ms={} meta_ms={} publish_ms={}",
                basename(self.root()), meta.len(), meta_deletes.len(), (meta_at - row_at).as_millis(),
                (publish_at - meta_at).as_millis(), publish_at.elapsed().as_millis()
            );
        }
        Ok(())
    }
}

impl<W: Worker + 'static> IndexProcessor<W> {
    /// `startWatcher`'s visit: `reconcileMetaEntry` against the stored
    /// paths, a stamp written at once, and every file queued, forced when it
    /// must be reprocessed.
    fn visit_standalone(&mut self, abs_path: &str) -> Visit {
        let cached = self.meta.get(abs_path);
        let present = self.catchup_vectors.contains(abs_path);
        let force_reprocess = match reconcile_meta_entry(abs_path, cached.as_ref(), present, self.catchup_target.as_deref()) {
            Reconciliation::Stamp(entry) => {
                self.meta.put(abs_path, entry, false);
                false
            }
            Reconciliation::Reprocess { .. } => true,
            Reconciliation::Current => false,
        };
        Visit::Queue { force_reprocess, counted: true }
    }
}

/// `reconcileProject` with `WatcherManager.catchupScan`'s visit, over this
/// processor's MetaCache and store.
impl<W: Worker + 'static> WatchProcessor for IndexProcessor<W> {
    /// `knownPaths`: the cached paths under the root, then the stored paths
    /// the cache lacks. The stored paths are kept as the catch-up's
    /// `vectorPaths`. A failed store read leaves none, as a thrown
    /// `getDistinctPathsForPrefix` would fail the reconcile in Node; here the
    /// catch-up goes on with the cached paths and logs the error.
    fn known_paths(&mut self) -> Vec<String> {
        // A registry that cannot be read leaves the catch-up without a target
        // (Node's reconcile would fail); live batches still retry on it.
        self.catchup_target = self.migration_target().unwrap_or_else(|e| {
            eprintln!("[gmaxd] migration target unread for {}: {e:#}", self.policy.project_root);
            None
        });
        self.catchup_misses = 0;
        let root = &self.policy.project_root;
        let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
        let cached = self.meta.keys_with_prefix(&prefix);
        let vectors = match self.rt.block_on(distinct_paths_for_prefix(&self.db, &prefix)) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[gmaxd] stored path listing failed for {prefix}: {e:#}");
                Default::default()
            }
        };
        let cached_set: HashSet<&String> = cached.iter().collect();
        let mut known: Vec<String> = cached.clone();
        known.extend(vectors.iter().filter(|p| !cached_set.contains(p)).cloned());
        self.catchup_vectors = vectors.into_iter().collect();
        self.catchup_cached = cached;
        known
    }

    /// `refreshMarkdownDocStatus` over the catch-up's cached and stored
    /// paths, for an LMDB cache; an error is recorded at the root.
    fn before_walk(&mut self, state: &mut WalkState, aborted: &dyn Fn() -> bool) {
        let Some(lmdb) = self.meta.lmdb() else { return };
        let vectors = &self.catchup_vectors;
        let refreshed = self.rt.block_on(refresh_markdown_doc_status(
            &self.policy,
            lmdb,
            &self.db,
            &self.catchup_cached,
            &|p| vectors.contains(p),
            state,
            aborted,
        ));
        if let Err(e) = refreshed {
            state.errors.push((self.policy.project_root.clone(), format!("{e:#}")));
        }
    }

    /// The daemon holds writes (`pauseAll`): the shared store lease goes, so
    /// the version cleanup can take the exclusive one.
    fn hold_writes(&mut self) -> Result<()> {
        self.lease.release()
    }

    /// The shared store lease again, before any batch writes.
    fn resume_writes(&mut self) -> Result<()> {
        if self.lease.released() {
            self.lease = StoreLease::acquire_shared(Options::new(&self.store_dir).role("gmaxd"))?;
        }
        Ok(())
    }

    /// `WatcherManager`'s `onReindex`: the line, then the registered entry
    /// rewritten with `lastIndexed` now and `chunkCount` from
    /// `countRowsForPath(root)`, its old count kept when the count fails. Node
    /// writes it after the batch goes on; here the watcher thread waits for
    /// it. A failed write is logged as the daemon's `unhandledRejection`
    /// handler prints the rejected promise.
    fn reindexed(&self, files: usize, ms: u64) {
        if let Some(f) = &self.standalone {
            return f(files, ms);
        }
        let Some(home) = &self.registry_home else { return };
        let root = self.root();
        let name = basename(root);
        eprintln!("[daemon:{name}] Reindexed {files} file{} ({:.1}s)", if files != 1 { "s" } else { "" }, ms as f64 / 1000.0);
        let mut entry = match get_project_raw(home, root) {
            Ok(Some(entry)) => entry,
            Ok(None) => return,
            Err(e) => return eprintln!("[daemon] unhandledRejection: Error: {e:#}"),
        };
        let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
        let counted = self.rt.block_on(async { self.db.ensure_table().await?.count_rows(Some(path_starts_with(&prefix))).await.map_err(anyhow::Error::from) });
        entry.insert("lastIndexed".into(), iso_now().into());
        match counted {
            Ok(n) => {
                entry.insert("chunkCount".into(), n.into());
            }
            Err(e) => eprintln!("[daemon:{name}] Failed to query chunk count: Error: {e:#}"),
        }
        if let Err(e) = register_project(home, &entry) {
            eprintln!("[daemon] unhandledRejection: Error: {e:#}");
        }
    }

    /// `catchupScan`'s visit. A file the policy cannot classify is protected
    /// and absent; one it does not index is absent. Then `reconcileMetaEntry`
    /// against the catch-up's stored paths: a stamp is written at once and
    /// the stamped entry checked on, and a reprocess is queued forced. A file
    /// the cache describes is not queued; one with a hash and the same size
    /// is read, and the same content only moves the entry's mtime. Anything
    /// else is queued. An error after the classification protects the file,
    /// which stays present.
    fn visit(&mut self, abs_path: &str, rel_path: &str, state: &mut WalkState) -> Visit {
        if self.standalone.is_some() {
            return self.visit_standalone(abs_path);
        }
        let stats = match self.policy.classify_file(abs_path) {
            FileStatus::Error { error, protected_path } => {
                state.protected_paths.push(protected_path.clone());
                state.errors.push((protected_path, error));
                return Visit::Absent;
            }
            FileStatus::Excluded(_) | FileStatus::Missing => return Visit::Absent,
            FileStatus::Indexable(stats) => stats,
        };
        let mut cached = self.meta.get(abs_path);
        let present = self.catchup_vectors.contains(abs_path);
        match reconcile_meta_entry(abs_path, cached.as_ref(), present, self.catchup_target.as_deref()) {
            Reconciliation::Current => {}
            Reconciliation::Stamp(entry) => {
                self.meta.put(abs_path, entry.clone(), false);
                cached = Some(entry);
            }
            Reconciliation::Reprocess { .. } => return Visit::Queue { force_reprocess: true, counted: true },
        }
        let (stat_mtime, stat_size) = (mtime_ms(&stats), stats.len());
        if is_file_cached(cached.as_ref(), stat_mtime, stat_size) {
            return Visit::Present { cached: true };
        }
        // Only the mtime changed: verify the hash in process.
        if let Some(observed) = cached.as_ref().filter(|c| !c.hash.is_empty() && c.size == stat_size) {
            let snapshot = match read_file_snapshot(abs_path, Some(self.root())) {
                Ok(s) => s,
                Err(e) => {
                    state.protected_paths.push(abs_path.to_string());
                    state.errors.push((abs_path.to_string(), e.to_string()));
                    return Visit::Present { cached: false };
                }
            };
            let snap_mtime = snapshot_mtime_ms(snapshot.mtime);
            if snapshot.size != stat_size || snap_mtime != stat_mtime {
                return Visit::Queue { force_reprocess: false, counted: false };
            }
            if crate::chunk::sha256_hex(&snapshot.buffer) == observed.hash {
                // Never replace newer metadata or bring back a removed entry.
                let current = self.meta.get(abs_path);
                if current.as_ref().is_some_and(|c| {
                    c.hash == observed.hash
                        && c.mtime_ms == observed.mtime_ms
                        && c.size == observed.size
                        && c.hash_version == observed.hash_version
                        && c.has_vectors == observed.has_vectors
                }) {
                    self.meta.put(abs_path, MetaEntry { mtime_ms: stat_mtime, ..observed.clone() }, false);
                }
                return Visit::Present { cached: true };
            }
        }
        if self.catchup_misses < 5 && crate::walk::watch::cli::verbose() {
            let was = cached.as_ref().map_or("null".to_string(), |c| format!("mtime={} size={}", c.mtime_ms.trunc(), c.size));
            eprintln!("[catchup] miss {rel_path}: cached={was} stat=mtime={} size={stat_size}", stat_mtime.trunc());
            self.catchup_misses += 1;
        }
        Visit::Queue { force_reprocess: false, counted: true }
    }

    fn catchup_scan(&self) -> bool {
        self.standalone.is_none()
    }

    /// The installed pool's limits for a worker it shares; else 1 file at a
    /// time.
    fn batch_concurrency(&self) -> (usize, usize) {
        match (&self.shared, crate::index::pool::installed()) {
            (Some(_), Some(pool)) => pool.limits().batch_concurrency(),
            _ => (1, 1),
        }
    }
}

#[cfg(test)]
mod tests;
