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
use super::worker::{Worker, WorkerError, snapshot_mtime_ms};
use crate::generation::project::{CachedTarget, ProjectGeneration};
use crate::lease::{Options, StoreLease};
use crate::markdown::refresh::refresh_markdown_doc_status;
use crate::walk::content::{SnapshotError, mtime_ms, read_file_snapshot};
use crate::walk::node_path::basename;
use crate::walk::policy::{FileStatus, ProjectFilePolicy};
use crate::walk::walker::WalkState;
use crate::walk::watch::cli::WatchProcessor;
use crate::walk::watch::control::BatchControl;
use crate::walk::watch::queue::{FileEvent, FileOutcome, FileProcessor, Recheck, WriteError};
use crate::write::rows::{RowWrite, apply_reused_embeddings, keep_stored_rows, write_rows};
use crate::write::table::WriteTable;
use anyhow::Result;
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::LazyLock;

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

/// `isLanceCorruptionError`.
static LANCE_CORRUPTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Not found:.*\.lance(?:[^a-z]|$)").unwrap());

pub struct IndexProcessor<W: Worker> {
    policy: Rc<ProjectFilePolicy>,
    worker: W,
    meta: Box<dyn MetaStore>,
    db: WriteTable,
    rt: tokio::runtime::Runtime,
    lease: StoreLease,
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
            worker,
            meta,
            db,
            rt,
            lease,
            target,
            catchup_target: None,
            generation_mark,
            on_commit: None,
            catchup_vectors: HashSet::new(),
            catchup_cached: Vec::new(),
        })
    }

    /// Runs `f` after every committed write.
    pub fn set_on_commit(&mut self, f: Box<dyn FnMut()>) {
        self.on_commit = Some(f);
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
        let stats = match self.policy.classify_file(abs_path) {
            FileStatus::Error { error, .. } => {
                eprintln!("[gmaxd] Policy could not classify {abs_path}: {error}");
                return FileOutcome::Retry;
            }
            FileStatus::Excluded(_) | FileStatus::Missing => {
                return if event == FileEvent::Unlink || self.meta.get(abs_path).is_some() {
                    FileOutcome::PureDelete
                } else {
                    FileOutcome::Unchanged
                };
            }
            FileStatus::Indexable(stats) => stats,
        };
        if disk_critical {
            return FileOutcome::Defer { reason: "disk-pressure", stop: false, backend_unavailable: false };
        }
        // Node reads the target at the start of each batch, and a registry
        // it cannot read fails the batch, which retries.
        let target = match self.migration_target() {
            Ok(t) => t,
            Err(e) => return self.failed(abs_path, &format!("{e:#}"), false, control),
        };
        let target = target.as_deref();
        let cached = self.meta.get(abs_path);
        let force_reprocess = force || is_off_generation(cached.as_ref(), target);
        let cache_current = is_meta_entry_cache_current(cached.as_ref(), target);
        let (stat_mtime, stat_size) = (mtime_ms(&stats), stats.len());
        if !force_reprocess && cache_current && is_file_cached(cached.as_ref(), stat_mtime, stat_size) {
            return FileOutcome::Unchanged;
        }

        // Only the mtime changed: verify in process.
        if !force_reprocess
            && let Some(c) = cached.as_ref().filter(|c| {
                c.doc_status_refresh != Some(DocStatusRefresh::Pending) && !c.hash.is_empty() && c.size == stat_size
            })
        {
            let snapshot = match read_file_snapshot(abs_path, Some(self.root())) {
                Ok(s) => s,
                Err(e) => return self.snapshot_failed(abs_path, e, control),
            };
            let snap_mtime = snapshot_mtime_ms(snapshot.mtime);
            if snapshot.size != stat_size || snap_mtime != stat_mtime {
                return self.failed(abs_path, "File changed after policy classification", false, control);
            }
            if crate::chunk::sha256_hex(&snapshot.buffer) == c.hash {
                let entry = MetaEntry { mtime_ms: snap_mtime, ..c.clone() };
                return FileOutcome::Updated { meta: pending(entry, None), replace: false, reindexed: false };
            }
        }

        // A forced reprocess is a repair; it must not trust what is stored.
        let stored = match cached.as_ref() {
            Some(c) if !force_reprocess && c.has_vectors != Some(false) && !c.hash.is_empty() => {
                match self.rt.block_on(self.db.get_stored_rows(abs_path)) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        eprintln!("[gmaxd] stored row lookup failed for {abs_path}: {e:#}");
                        None
                    }
                }
            }
            _ => None,
        };
        let started = std::time::Instant::now();
        let keys: Option<HashSet<String>> =
            stored.as_ref().filter(|s| !s.embeddings.is_empty()).map(|s| s.embeddings.keys().cloned().collect());
        let stop = || control.is_some_and(|c| c.aborted().is_some());
        let mut result = match self.worker.process_file_until(abs_path, &self.policy.project_root, keys.as_ref(), &stop) {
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
            "[gmaxd] Embedded {}: {vectors} chunks, {} reused, {} kept ({} moved), {} written ({:.1}s)",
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

impl<W: Worker> FileProcessor for IndexProcessor<W> {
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
        if let Err(e) = self.rt.block_on(write_rows(&self.db, rows, deletes)) {
            let msg = format!("{e:#}");
            return Err(if LANCE_CORRUPTION.is_match(&msg) { WriteError::Corruption(msg) } else { WriteError::Other(msg) });
        }
        for (path, m, replaced) in meta {
            self.meta.put(path, m.entry.clone(), *replaced);
        }
        for path in meta_deletes {
            self.meta.delete(path);
        }
        if let Some(f) = self.on_commit.as_mut() {
            f();
        }
        Ok(())
    }
}

/// `reconcileProject` with `startWatcher`'s visit, over this processor's
/// MetaCache and store.
impl<W: Worker> WatchProcessor for IndexProcessor<W> {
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

    /// The visit: `reconcileMetaEntry` against the catch-up's stored paths;
    /// a stamp is written at once (`put` without rows), and a reprocess
    /// forces the file.
    fn needs_reprocess(&mut self, abs_path: &str) -> bool {
        let cached = self.meta.get(abs_path);
        let present = self.catchup_vectors.contains(abs_path);
        match reconcile_meta_entry(abs_path, cached.as_ref(), present, self.catchup_target.as_deref()) {
            Reconciliation::Current => false,
            Reconciliation::Stamp(entry) => {
                self.meta.put(abs_path, entry, false);
                false
            }
            Reconciliation::Reprocess { .. } => true,
        }
    }
}

#[cfg(test)]
mod tests;
