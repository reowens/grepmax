//! `initialSync` (`src/lib/index/syncer.ts`) in daemon mode, where the caller
//! hands in the store and the MetaCache: coherence over the cached and stored
//! paths, the walk with each file through the worker, flushes of 2,000
//! vectors (or 2,000 deletes or meta entries), stale cleanup and the final
//! policy pass. A full sync reads no stored rows and keeps none.
//!
//! As in Node with full-table maintenance contained
//! (`fullTableMaintenanceDisabled()`), the compaction every 10 flushes and the
//! closing `runMaintenance` do nothing, so neither is called.
//!
//! Differences from Node, by design of the port:
//! - The walk runs first, then the files in walk order (Node's walk is
//!   lazy). [`initial_sync`] runs each file's worker step on the caller's
//!   thread, 1 at a time; [`initial_sync_shared`] keeps up to
//!   [`SyncOptions::concurrency`] files in flight (`maxConcurrency`), each
//!   worker step on a blocking thread, and takes their results in the order
//!   they finish, as Node's continuations run. A cache hit never waits for a
//!   place. With 1 file at a time the flush points are Node's with
//!   `GMAX_WORKER_THREADS=1`; with more, rows land in the order files finish,
//!   which varies from run to run in Node too.
//! - Each file's worker step runs under `catch_unwind`, as the queue runs
//!   each file's step: a panic fails that file as Node's throw does. The
//!   flushes and MetaCache writes are outside it, so a failed cache write
//!   still stops the run.
//! - The registry is read only when [`SyncOptions::generation`] is given;
//!   without it there is no stale-generation refusal and no migration
//!   target, as Node answers for a root the registry does not hold.
//! - A stop is [`SyncOptions::stop`], Node's abort signal: it is asked at
//!   Node's `throwIfSyncAborted` points, between files and between the
//!   worker's rows, and the run then ends with [`SyncAborted`]. A file still
//!   in flight when the stop comes is dropped, as Node's pool rejects it;
//!   the run waits for its worker step to see the stop.
//! - A dry run ([`SyncOptions::dry_run`]) follows `dryRun`'s branches: no
//!   coherence pass and no cached paths, so no stale cleanup; files the
//!   MetaCache knows are cache hits and every other file counts as indexed;
//!   no row, cache or delete is written.

use super::coherence::{CURRENT_META_HASH_VERSION, Reconciliation, is_file_cached, reconcile_meta_entry};
use super::meta_port::{MetaEntry, MetaStore};
use super::worker::{FileResult, Worker, WorkerError};
use crate::generation::project::ProjectGeneration;
use crate::markdown::refresh::refresh_markdown_doc_status;
use crate::walk::node_path::{join, resolve};
use crate::walk::policy::{FileStatus, ProjectFilePolicy};
use crate::walk::walker::{WalkState, is_path_protected, walk};
use crate::write::rows::{Record, RowWrite, write_rows};
use crate::write::table::{WriteTable, path_starts_with, str_at};
use anyhow::{Result, anyhow};
use futures::stream::FuturesUnordered;
use futures::{FutureExt, StreamExt, TryStreamExt};
use indexmap::{IndexMap, IndexSet};
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `batchLimit`.
pub const BATCH_LIMIT: usize = 2000;

#[derive(Default)]
pub struct SyncOptions {
    pub project_root: String,
    pub reset: bool,
    /// `dryRun`: walk and classify every file, write nothing.
    pub dry_run: bool,
    /// `embeddingGenerationMark(generation)` written on each entry.
    pub generation_mark: Option<String>,
    /// The generation and registry `initialSync` checks the project against:
    /// a stale project is refused and a migrating one gets its target.
    pub generation: Option<ProjectGeneration>,
    /// `onProgress`.
    pub on_progress: Option<Box<dyn Fn(&SyncProgress) + Send + Sync>>,
    /// `signal`: set it to stop the run.
    pub stop: Option<Arc<AtomicBool>>,
    /// `getWorkerPool()` right after the scan starts: an error ends the run
    /// there, as the pool's spawn denial throws out of `initialSync`.
    pub start_pool: Option<Box<dyn Fn() -> Result<()> + Send + Sync>>,
    /// `maxConcurrency`: files [`initial_sync_shared`] keeps in flight (0
    /// counts as 1).
    pub concurrency: usize,
    /// The walk's `timer("index", "Walk")` line, as the CLI's direct mode
    /// prints it; the caller prints the FTS and Total lines.
    pub timers: bool,
}

/// `timer(tag, label)`'s line once stopped: `[index] Walk: 0.4s`, in
/// minutes past 60 s.
pub fn timer_line(label: &str, start: std::time::Instant) -> String {
    let ms = start.elapsed().as_millis() as f64;
    let elapsed = if ms > 60_000.0 {
        format!("{}min", crate::cli::out::to_fixed(ms / 60_000.0, 1))
    } else {
        format!("{}s", crate::cli::out::to_fixed(ms / 1000.0, 1))
    };
    format!("[index] {label}: {elapsed}")
}

/// `InitialSyncProgress`; `total` stays 0 while the run goes, as in Node.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncProgress {
    pub processed: usize,
    pub indexed: usize,
    pub total: usize,
    pub file_path: String,
}

/// The `AbortError` (`Aborted`) a stopped run ends with.
#[derive(Debug)]
pub struct SyncAborted;

impl std::fmt::Display for SyncAborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aborted")
    }
}

impl std::error::Error for SyncAborted {}

#[derive(Debug, Default)]
pub struct SyncResult {
    pub processed: usize,
    pub indexed: usize,
    pub failed_files: usize,
    pub cache_hits: usize,
    pub walked_files: usize,
    pub flushes: usize,
    pub stale: usize,
    pub final_policy_deletes: usize,
    pub degraded: bool,
    pub scan_errors: usize,
}

impl SyncResult {
    pub fn to_json(&self) -> Value {
        json!({
            "processed": self.processed,
            "indexed": self.indexed,
            "total": self.processed,
            "failedFiles": self.failed_files,
            "cacheHits": self.cache_hits,
            "walkedFiles": self.walked_files,
            "flushes": self.flushes,
            "stale": self.stale,
            "finalPolicyDeletes": self.final_policy_deletes,
            "degraded": self.degraded,
            "scanErrors": self.scan_errors,
        })
    }
}

/// `findGitRoot`.
pub fn find_git_root(start: &str) -> Option<String> {
    let mut dir = resolve(start);
    loop {
        if std::path::Path::new(&join(&dir, ".git")).exists() {
            return Some(dir);
        }
        let parent = crate::walk::node_path::dirname(&dir);
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

/// A root with a trailing separator, the prefix of every path under it:
/// `/` as Node writes it on Unix, `\` on Windows, where the stored paths
/// are `path.win32`'s.
fn with_sep(p: &str) -> String {
    let sep = std::path::MAIN_SEPARATOR;
    if p.ends_with(sep) { p.to_string() } else { format!("{p}{sep}") }
}

/// `getDistinctPathsForPrefix`: opens (or creates) the table, as Node's
/// `ensureTable` does.
pub async fn distinct_paths_for_prefix(db: &WriteTable, prefix: &str) -> Result<IndexSet<String>> {
    let table = db.ensure_table().await?;
    let prefix = with_sep(prefix);
    let mut stream =
        table.query().select(Select::columns(&["path"])).only_if(path_starts_with(&prefix)).execute().await?;
    let mut out = IndexSet::new();
    while let Some(batch) = stream.try_next().await? {
        let col = batch.column_by_name("path").ok_or_else(|| anyhow!("no path column"))?;
        for i in 0..batch.num_rows() {
            if let Some(p) = str_at(col.as_ref(), i) {
                out.insert(p);
            }
        }
    }
    Ok(out)
}

/// What every file's task reads besides the file.
struct Plan<'p> {
    resolved_root: &'p str,
    force_reprocess: bool,
    reprocess: &'p HashSet<String>,
    must_rewrite: &'p HashSet<String>,
    vector_paths: &'p IndexSet<String>,
    mark: Option<&'p str>,
}

/// A file whose worker step ran on another thread: its path, its walk path,
/// its cached entry and the worker's answer.
type InFlight = (String, String, Option<MetaEntry>, Result<FileResult, WorkerError>);

/// The worker step under `catch_unwind`: a panic fails the file.
fn run_worker(worker: &dyn Worker, abs_path: &str, root: &str, stop: &dyn Fn() -> bool) -> Result<FileResult, WorkerError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker.process_file_until(abs_path, root, None, stop)))
        .unwrap_or_else(|panic| Err(WorkerError::Failed(crate::walk::watch::queue::panic_message(panic.as_ref()))))
}

/// Where the files' worker steps run.
enum Files<'w> {
    Inline(&'w dyn Worker),
    Shared(Arc<dyn Worker + Send + Sync>, usize),
}

struct Syncer<'a> {
    db: &'a WriteTable,
    dry_run: bool,
    on_progress: Option<&'a (dyn Fn(&SyncProgress) + Send + Sync)>,
    stop: Option<&'a AtomicBool>,
    /// `abortObserved`: a worker step ended by the stop.
    abort_observed: bool,
    meta: &'a mut dyn MetaStore,
    policy: ProjectFilePolicy,
    state: WalkState,
    batch: Vec<Record>,
    pending_meta: IndexMap<String, MetaEntry>,
    pending_deletes: IndexSet<String>,
    pending_meta_deletes: IndexSet<String>,
    seen: IndexSet<String>,
    unstable: HashSet<String>,
    flush_error: Option<String>,
    should_skip_cleanup: bool,
    result: SyncResult,
}

impl Syncer<'_> {
    fn stopped(&self) -> bool {
        self.stop.is_some_and(|s| s.load(Ordering::SeqCst))
    }

    /// `throwIfSyncAborted`.
    fn check_abort(&mut self) -> Result<(), SyncAborted> {
        if !self.stopped() && !self.abort_observed {
            return Ok(());
        }
        self.should_skip_cleanup = true;
        Err(SyncAborted)
    }

    /// `markProgress` and the other `onProgress` calls.
    fn progress(&self, file_path: &str) {
        if let Some(f) = self.on_progress {
            f(&SyncProgress {
                processed: self.result.processed,
                indexed: self.result.indexed,
                total: 0,
                file_path: file_path.to_string(),
            });
        }
    }

    fn protect(&mut self, protected_path: String, error: String) {
        if !self.state.protected_paths.contains(&protected_path) {
            self.state.protected_paths.push(protected_path.clone());
        }
        self.state.errors.push((protected_path, error));
    }

    fn mark_unstable(&mut self, path: &str) {
        if self.unstable.insert(path.to_string()) {
            self.result.failed_files += 1;
        }
    }

    /// The path's rows and entry go at the next flush.
    fn queue_delete(&mut self, path: &str) {
        self.pending_deletes.insert(path.to_string());
        self.pending_meta.shift_remove(path);
        self.pending_meta_deletes.insert(path.to_string());
    }

    /// `flush(force)`. After a failed flush every later one fails unrun, as
    /// Node's rejected `flushLock` chain does.
    async fn flush(&mut self, force: bool) -> Result<(), String> {
        let should = force
            || self.batch.len() >= BATCH_LIMIT
            || self.pending_deletes.len() >= BATCH_LIMIT
            || self.pending_meta.len() >= BATCH_LIMIT
            || self.pending_meta_deletes.len() >= BATCH_LIMIT;
        if !should {
            return Ok(());
        }
        if let Some(e) = &self.flush_error {
            return Err(e.clone());
        }
        self.check_abort().map_err(|e| e.to_string())?;
        let records = std::mem::take(&mut self.batch);
        let meta_entries = std::mem::take(&mut self.pending_meta);
        let mut deletes: Vec<String> = std::mem::take(&mut self.pending_deletes).into_iter().collect();
        let meta_deletes: Vec<String> = std::mem::take(&mut self.pending_meta_deletes).into_iter().collect();
        let mut authoritative = Vec::new();
        if !meta_deletes.is_empty() {
            self.policy.invalidate_ignore_cache();
            for candidate in meta_deletes {
                match self.policy.classify_file(&candidate) {
                    FileStatus::Missing | FileStatus::Excluded(_) => {
                        authoritative.push(candidate);
                        continue;
                    }
                    status => {
                        if let Some(i) = deletes.iter().position(|d| *d == candidate) {
                            deletes.remove(i);
                        }
                        self.seen.insert(candidate.clone());
                        self.mark_unstable(&candidate);
                        if let FileStatus::Error { error, protected_path } = status {
                            self.protect(protected_path, error);
                        }
                    }
                }
            }
        }
        self.check_abort().map_err(|e| e.to_string())?;
        if self.dry_run {
            // `flushBatch(..., dryRun)` returns before any write.
            self.result.flushes += 1;
            return Ok(());
        }
        let written = write_rows(self.db, RowWrite { records, ..Default::default() }, &deletes).await;
        if let Err(e) = written {
            let msg = format!("{e:#}");
            eprintln!("[index] flush error: {msg}");
            self.flush_error = Some(msg.clone());
            self.should_skip_cleanup = true;
            return Err(msg);
        }
        for (p, entry) in meta_entries {
            self.meta.put(&p, entry, true);
        }
        for p in authoritative {
            self.meta.delete(&p);
        }
        self.result.flushes += 1;
        Ok(())
    }

    /// 1 walked file run on the caller's thread, the body of `schedule`'s task.
    async fn file(&mut self, worker: &dyn Worker, plan: &Plan<'_>, abs_path: &str, rel_path: &str) {
        if self.stopped() {
            self.should_skip_cleanup = true;
            return;
        }
        let outcome = match self.before_worker(plan, abs_path, rel_path).await {
            Ok(Some(cached)) => {
                let stop = || self.stopped();
                let result = run_worker(worker, abs_path, plan.resolved_root, &stop);
                self.after_worker(plan, abs_path, rel_path, cached, result).await
            }
            Ok(None) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(err) = outcome {
            self.failed(abs_path, rel_path, err).await;
        }
    }

    /// A file whose worker step ran elsewhere: the rest of its task.
    async fn finish(&mut self, plan: &Plan<'_>, done: InFlight) {
        let (abs_path, rel_path, cached, result) = done;
        if let Err(err) = self.after_worker(plan, &abs_path, &rel_path, cached, result).await {
            self.failed(&abs_path, &rel_path, err).await;
        }
    }

    /// The task's `catch`.
    async fn failed(&mut self, abs_path: &str, rel_path: &str, err: WorkerError) {
        // `isAbortError`: the step was ended by the stop.
        if self.stopped() {
            self.abort_observed = true;
            self.should_skip_cleanup = true;
            return;
        }
        match err {
            WorkerError::NotFound(_) => {
                self.queue_delete(abs_path);
                self.result.processed += 1;
                self.progress(rel_path);
                let _ = self.flush(false).await;
            }
            WorkerError::Failed(msg) => {
                self.mark_unstable(abs_path);
                self.result.processed += 1;
                self.seen.insert(abs_path.to_string());
                eprintln!("[sync] Failed to process {rel_path}: {msg}");
                self.progress(rel_path);
            }
        }
    }

    /// The task up to `processFileWithRetry`: the classify and the cache
    /// check. `Some(cached)` when the file goes to the worker.
    async fn before_worker(
        &mut self,
        plan: &Plan<'_>,
        abs_path: &str,
        rel_path: &str,
    ) -> Result<Option<Option<MetaEntry>>, WorkerError> {
        let stats = match self.policy.classify_file(abs_path) {
            FileStatus::Error { error, protected_path } => {
                self.protect(protected_path, error);
                self.mark_unstable(abs_path);
                return Ok(None);
            }
            FileStatus::Missing => {
                self.queue_delete(abs_path);
                self.result.processed += 1;
                self.progress(rel_path);
                return self.flush(false).await.map(|()| None).map_err(WorkerError::Failed);
            }
            FileStatus::Excluded(_) => return Ok(None),
            FileStatus::Indexable(stats) => stats,
        };
        let cached = self.meta.get(abs_path);
        let force_path = plan.force_reprocess || plan.reprocess.contains(abs_path);
        let (mtime, size) = (crate::walk::content::mtime_ms(&stats), stats.len());
        if !force_path && is_file_cached(cached.as_ref(), mtime, size) {
            self.result.cache_hits += 1;
            self.result.processed += 1;
            self.seen.insert(abs_path.to_string());
            self.progress(rel_path);
            return Ok(None);
        }
        Ok(Some(cached))
    }

    /// The task from the worker's answer on.
    async fn after_worker(
        &mut self,
        plan: &Plan<'_>,
        abs_path: &str,
        rel_path: &str,
        cached: Option<MetaEntry>,
        result: Result<FileResult, WorkerError>,
    ) -> Result<(), WorkerError> {
        let flushed = |r: Result<(), String>| r.map_err(WorkerError::Failed);
        let result = result?;
        // The pool rejects `processFile` with an AbortError the moment the
        // signal fires, even while its worker still runs the file.
        if self.stopped() {
            return Err(WorkerError::Failed("The operation was aborted".into()));
        }
        match self.policy.classify_file(abs_path) {
            FileStatus::Error { error, protected_path } => {
                self.protect(protected_path, error);
                self.mark_unstable(abs_path);
                self.seen.insert(abs_path.to_string());
                return Ok(());
            }
            FileStatus::Excluded(_) | FileStatus::Missing => {
                self.queue_delete(abs_path);
                self.result.processed += 1;
                self.seen.insert(abs_path.to_string());
                self.progress(rel_path);
                return flushed(self.flush(false).await);
            }
            FileStatus::Indexable(current) => {
                if crate::walk::content::mtime_ms(&current) != result.mtime_ms || current.len() != result.size {
                    return Err(WorkerError::Failed("File changed while it was being indexed".into()));
                }
            }
        }
        let has_vectors = !result.records.is_empty();
        let entry = MetaEntry {
            hash: result.hash.clone(),
            mtime_ms: result.mtime_ms,
            size: result.size,
            hash_version: Some(CURRENT_META_HASH_VERSION),
            has_vectors: Some(has_vectors),
            doc_status_refresh: None,
            generation: plan.mark.map(str::to_string),
        };
        if result.should_delete {
            if !self.dry_run {
                self.pending_deletes.insert(abs_path.to_string());
                self.pending_meta.insert(abs_path.to_string(), entry);
                self.pending_meta_deletes.shift_remove(abs_path);
                let r = self.flush(false).await;
                flushed(r)?;
            }
            self.result.processed += 1;
            self.seen.insert(abs_path.to_string());
            self.progress(rel_path);
            return Ok(());
        }
        if !plan.force_reprocess
            && !plan.must_rewrite.contains(abs_path)
            && cached.as_ref().is_some_and(|c| c.hash == result.hash)
            && plan.vector_paths.contains(abs_path) == has_vectors
        {
            if !self.dry_run {
                self.meta.put(abs_path, entry, false);
            }
            self.result.processed += 1;
            self.seen.insert(abs_path.to_string());
            self.progress(rel_path);
            return Ok(());
        }
        if self.dry_run {
            self.result.processed += 1;
            self.result.indexed += 1;
            self.seen.insert(abs_path.to_string());
            self.progress(rel_path);
            return Ok(());
        }
        self.pending_deletes.insert(abs_path.to_string());
        self.pending_meta_deletes.shift_remove(abs_path);
        if has_vectors {
            self.batch.extend(result.records);
            self.result.indexed += 1;
        }
        self.pending_meta.insert(abs_path.to_string(), entry);
        self.seen.insert(abs_path.to_string());
        self.result.processed += 1;
        self.progress(rel_path);
        flushed(self.flush(false).await)
    }

    /// Classify `candidates` in slices of 50 with a fresh ignore cache each;
    /// answers the missing or excluded ones of each slice through `slice_done`.
    fn classify_slice(&mut self, slice: &[String], final_pass: bool) -> Result<Vec<String>, SyncAborted> {
        self.policy.invalidate_ignore_cache();
        let mut authoritative = Vec::new();
        for candidate in slice {
            self.check_abort()?;
            match self.policy.classify_file(candidate) {
                FileStatus::Missing | FileStatus::Excluded(_) => authoritative.push(candidate.clone()),
                FileStatus::Error { error, protected_path } => {
                    self.protect(protected_path, error);
                    if final_pass {
                        self.mark_unstable(candidate);
                    }
                }
                FileStatus::Indexable(stat) => {
                    if !final_pass {
                        self.mark_unstable(candidate);
                    } else if !self.dry_run {
                        let cached = self.meta.get(candidate);
                        let current = cached.is_some_and(|c| {
                            c.mtime_ms == crate::walk::content::mtime_ms(&stat) && c.size == stat.len()
                        });
                        if !current {
                            self.mark_unstable(candidate);
                        }
                    }
                }
            }
        }
        Ok(authoritative)
    }
}

/// `initialSync` with the store, the MetaCache and the worker supplied,
/// 1 file at a time on the caller's thread.
pub async fn initial_sync(
    db: &WriteTable,
    meta: &mut dyn MetaStore,
    worker: &dyn Worker,
    options: &SyncOptions,
) -> Result<SyncResult> {
    sync(db, meta, Files::Inline(worker), options).await
}

/// `initialSync` with up to [`SyncOptions::concurrency`] files in flight,
/// each worker step on a blocking thread of the current runtime.
pub async fn initial_sync_shared(
    db: &WriteTable,
    meta: &mut dyn MetaStore,
    worker: Arc<dyn Worker + Send + Sync>,
    options: &SyncOptions,
) -> Result<SyncResult> {
    let window = options.concurrency.max(1);
    sync(db, meta, Files::Shared(worker, window), options).await
}

async fn sync(db: &WriteTable, meta: &mut dyn MetaStore, files: Files<'_>, options: &SyncOptions) -> Result<SyncResult> {
    let resolved_root = resolve(&options.project_root);
    if crate::walk::private::blocked(&resolved_root) {
        anyhow::bail!(crate::walk::private::REFUSAL);
    }
    // A project migrating in place re-embeds every file not yet on this mark.
    let target = match &options.generation {
        Some(g) => g.sync_target(&resolved_root)?,
        None => None,
    };
    let stop = options.stop.as_deref();
    let stopped = || stop.is_some_and(|s| s.load(Ordering::SeqCst));
    let root_prefix = with_sep(&resolved_root);
    // findProjectRoot with no registered project: the nearest .git, else the root.
    let walk_root = find_git_root(&resolved_root).unwrap_or_else(|| resolved_root.clone());
    let mark = options.generation_mark.as_deref();
    eprintln!("[index] Root: {resolved_root}");
    let policy = ProjectFilePolicy::with_options(&resolved_root, &["**/.git/**", "**/.gmax/**"], None);

    let dry_run = options.dry_run;
    // A dry run reads neither store: no coherence, no stamps, nothing stale.
    let project_keys = if dry_run { Default::default() } else { meta.keys_with_prefix(&root_prefix) };
    if !dry_run {
        eprintln!("[index] Cached files: {}", project_keys.len());
    }
    let vector_paths =
        if dry_run { IndexSet::new() } else { distinct_paths_for_prefix(db, &root_prefix).await? };
    let mut state = WalkState::default();
    // `mc instanceof MetaCache && !reset`; there is no abort signal here.
    if !dry_run
        && !options.reset
        && let Some(lmdb) = meta.lmdb()
        && let Err(e) = refresh_markdown_doc_status(
            &policy,
            lmdb,
            db,
            &project_keys,
            &|p| vector_paths.contains(p),
            &mut state,
            &stopped,
        )
        .await
    {
        state.errors.push((resolved_root.clone(), format!("{e:#}")));
    }
    let mut reprocess: HashSet<String> = HashSet::new();
    let mut must_rewrite: HashSet<String> = HashSet::new();
    let mut stamped = 0usize;
    for key in &project_keys {
        match reconcile_meta_entry(key, meta.get(key).as_ref(), vector_paths.contains(key), target.as_deref()) {
            Reconciliation::Stamp(entry) => {
                meta.put(key, entry, false);
                stamped += 1;
            }
            Reconciliation::Reprocess { must_rewrite_vectors } => {
                reprocess.insert(key.clone());
                if must_rewrite_vectors {
                    must_rewrite.insert(key.clone());
                }
            }
            Reconciliation::Current => {}
        }
    }
    let key_set: HashSet<&String> = project_keys.iter().collect();
    for p in &vector_paths {
        if !key_set.contains(p) {
            reprocess.insert(p.clone());
            must_rewrite.insert(p.clone());
        }
    }
    if !project_keys.is_empty() || !vector_paths.is_empty() {
        eprintln!(
            "[index] Coherence: {} vector files / {} cached; {stamped} metadata stamps, {} paths to reconcile",
            vector_paths.len(),
            project_keys.len(),
            reprocess.len()
        );
    }
    let force_reprocess = options.reset;
    let cached_paths = if dry_run { Default::default() } else { meta.keys_with_prefix(&root_prefix) };

    let mut s = Syncer {
        db,
        dry_run,
        on_progress: options.on_progress.as_deref(),
        stop,
        abort_observed: false,
        meta,
        policy,
        state,
        batch: Vec::new(),
        pending_meta: IndexMap::new(),
        pending_deletes: IndexSet::new(),
        pending_meta_deletes: IndexSet::new(),
        seen: IndexSet::new(),
        unstable: HashSet::new(),
        flush_error: None,
        should_skip_cleanup: false,
        result: SyncResult::default(),
    };
    s.progress("Scanning...");
    if let Some(start) = &options.start_pool {
        start()?;
    }
    let walk_started = std::time::Instant::now();
    let mut walked = Vec::new();
    walk(&walk_root, &s.policy, &mut s.state, &mut |rel| {
        if stopped() {
            return false;
        }
        walked.push(rel);
        true
    });
    let plan = Plan {
        resolved_root: &resolved_root,
        force_reprocess,
        reprocess: &reprocess,
        must_rewrite: &must_rewrite,
        vector_paths: &vector_paths,
        mark,
    };
    let mut in_flight = FuturesUnordered::new();
    for rel in &walked {
        // Files whose worker answered while the walk went on finish first,
        // as Node's continuations run as soon as the pool settles them.
        while let Some(Some(done)) = in_flight.next().now_or_never() {
            s.finish(&plan, done).await;
        }
        if s.stopped() {
            eprintln!("[index] abort signal received during walk");
            s.should_skip_cleanup = true;
            break;
        }
        // `walkedFiles`: Node's walk is lazy, so a stop leaves out the files
        // its loop never reached.
        s.result.walked_files += 1;
        let abs = join(&walk_root, rel);
        let (worker, window) = match &files {
            Files::Inline(worker) => {
                s.file(*worker, &plan, &abs, rel).await;
                continue;
            }
            Files::Shared(worker, window) => (worker.clone(), *window),
        };
        if s.stopped() {
            s.should_skip_cleanup = true;
            continue;
        }
        let cached = match s.before_worker(&plan, &abs, rel).await {
            Ok(Some(cached)) => cached,
            Ok(None) => continue,
            Err(err) => {
                s.failed(&abs, rel, err).await;
                continue;
            }
        };
        let (root, path, flag) = (resolved_root.clone(), abs.clone(), options.stop.clone());
        let step = tokio::task::spawn_blocking(move || {
            let stop = || flag.as_ref().is_some_and(|f| f.load(Ordering::SeqCst));
            run_worker(worker.as_ref(), &path, &root, &stop)
        });
        let rel = rel.clone();
        in_flight.push(async move {
            let result = step.await.unwrap_or_else(|e| Err(WorkerError::Failed(e.to_string())));
            (abs, rel, cached, result)
        });
        // `schedule`: a full window waits for 1 file to finish.
        if in_flight.len() >= window
            && let Some(done) = in_flight.next().await
        {
            s.finish(&plan, done).await;
        }
    }
    while let Some(done) = in_flight.next().await {
        s.finish(&plan, done).await;
    }
    if stopped() {
        s.should_skip_cleanup = true;
    }
    if options.timers {
        eprintln!("{}", timer_line("Walk", walk_started));
    }
    eprintln!("[index] Walk: {} files", s.result.walked_files);
    eprintln!(
        "[index] Embed: {} new, {} cached, {} failed",
        s.result.indexed, s.result.cache_hits, s.result.failed_files
    );
    s.check_abort()?;
    let flushed = s.flush(true).await;
    if flushed.is_err() && s.flush_error.is_none() {
        s.check_abort()?;
    }
    if let Some(e) = &s.flush_error {
        return Err(anyhow!("{e}"));
    }
    s.check_abort()?;

    // Stale cleanup over both stores.
    let mut stale_source: IndexSet<String> = cached_paths.into_iter().collect();
    stale_source.extend(vector_paths.iter().cloned());
    let candidates: Vec<String> = stale_source
        .iter()
        .filter(|p| !s.seen.contains(*p) && !is_path_protected(p, &s.state))
        .cloned()
        .collect();
    let mut stale: Vec<String> = Vec::new();
    for slice in candidates.chunks(50) {
        let authoritative = s.classify_slice(slice, false)?;
        if !dry_run && !authoritative.is_empty() && !s.should_skip_cleanup {
            s.check_abort()?;
            db.delete_paths(&authoritative).await?;
            for c in &authoritative {
                s.meta.delete(c);
            }
            s.check_abort()?;
        }
        stale.extend(authoritative);
    }
    if !stale.is_empty() {
        eprintln!("[index] Stale cleanup: {} paths", stale.len());
    }

    // The final policy pass.
    let stale_set: HashSet<&String> = stale.iter().collect();
    let mut final_source = stale_source.clone();
    final_source.extend(s.seen.iter().cloned());
    let final_candidates: Vec<String> = final_source
        .into_iter()
        .filter(|p| !stale_set.contains(p) && !is_path_protected(p, &s.state))
        .collect();
    let mut final_deletes = 0usize;
    for slice in final_candidates.chunks(50) {
        let authoritative = s.classify_slice(slice, true)?;
        if !dry_run && !authoritative.is_empty() {
            s.check_abort()?;
            db.delete_paths(&authoritative).await?;
            for c in &authoritative {
                s.meta.delete(c);
            }
        }
        final_deletes += authoritative.len();
    }

    // FTS maintenance runs separately. Keep checking for cancellation after writes.
    if !dry_run && (s.result.indexed > 0 || !stale.is_empty() || final_deletes > 0) {
        s.check_abort()?;
    }

    s.result.stale = stale.len();
    s.result.final_policy_deletes = final_deletes;
    s.result.scan_errors = s.state.errors.len();
    s.result.degraded = !s.state.root_complete || !s.state.errors.is_empty() || s.result.failed_files > 0;
    if !dry_run && !s.result.degraded {
        s.check_abort()?;
    }
    Ok(s.result)
}

#[cfg(test)]
mod tests;
