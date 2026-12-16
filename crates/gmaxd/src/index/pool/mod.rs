//! The worker pool's file side (`WorkerPool` in `src/lib/workers/pool.ts`)
//! for a serving process: every background file, a sync's or a watcher's,
//! is admitted through 1 pool-wide gate of `backgroundIndexingLimit()`
//! files and runs on a set of model sessions of its own, as each Node worker
//! holds its own models, with `onnxThreadsFor(effectiveCpus, limit)` intra-op
//! threads.
//!
//! As in Node:
//! - The first set is made at start (Node's first worker); another is made
//!   only when a file waits with no set free and fewer than `maxWorkers`
//!   exist, and then only when more than 4 files per set wait or the oldest
//!   has waited `GMAX_WORKER_SCALE_UP_WAIT_MS` (2 s).
//! - Waiting files are admitted first come, first served, each to the oldest
//!   free set (`workers.find(w => !w.busy)`).
//! - Every 60 s, sets idle for more than 60 s are dropped, down to 1.
//! - A refused set reservation refuses every later file for the pool's
//!   life (`denySpawn`); files already running finish.
//!
//! Differs: the first set also encodes queries and is never dropped; a query
//! does not take a set from the gate (it waits at most 1 row on the session
//! lock), where Node sends it to an idle worker or spawns one. A stopped
//! waiter leaves the queue at the next 100 ms check, where Node's abort
//! listener removes it at once.

use crate::cli::admin::budget::Held;
use crate::embed::Embedder;
use crate::index::worker::{EmbedWorker, FileResult, Worker, WorkerError};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

/// `WORKER_RESOURCE_RESERVE_MB`: what each set after the first reserves.
const WORKER_RESOURCE_RESERVE_MB: f64 = 1536.0;
/// `SCALE_UP_BACKLOG_PER_WORKER`.
const SCALE_UP_BACKLOG_PER_WORKER: usize = 4;
/// `IDLE_WORKER_TIMEOUT_MS`, also the reaper's interval.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How often a waiting file checks its stop flag.
const STOP_CHECK: Duration = Duration::from_millis(100);

/// What `new WorkerPool()` and `initialSync` read once.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// `maxConcurrency` in `initialSync`: `Math.max(1, CONFIG.WORKER_THREADS)`.
    pub window: usize,
    /// `maxWorkers`.
    pub max_workers: usize,
    /// `backgroundIndexingLimit()`: files admitted at once, pool-wide.
    pub gate: f64,
    /// Each set's intra-op threads.
    pub threads: usize,
    /// `SCALE_UP_WAIT_MS`.
    pub scale_up_wait: Duration,
}

impl Limits {
    /// The limits for the daemon home `home`, from the same resolution as
    /// `status` reports (`host::workers`).
    pub fn for_home(home: &Path) -> Limits {
        let w = crate::daemon::commands::projects::host::workers(home);
        let num = |v: &Value| v.as_f64().unwrap_or(1.0);
        Limits {
            window: num(&w.setting["value"]).max(1.0).ceil() as usize,
            max_workers: num(&w.cpu["maxWorkers"]).max(1.0) as usize,
            gate: num(&w.cpu["backgroundIndexingLimit"]).max(1.0),
            threads: crate::daemon::commands::projects::host::pool_onnx_threads(home),
            scale_up_wait: scale_up_wait(std::env::var("GMAX_WORKER_SCALE_UP_WAIT_MS").ok().as_deref()),
        }
    }

    /// A watcher batch's files at once before its size cap: live,
    /// `DEFAULT_BATCH_CONCURRENCY` (`max(1, WORKER_THREADS - 1)`), and
    /// background, that capped at `backgroundIndexingAllowance()`. Node
    /// compares the tasks in flight with the cap, so a fraction admits its
    /// ceiling.
    pub fn batch_concurrency(&self) -> (usize, usize) {
        let live = self.window.saturating_sub(1).max(1);
        (live, live.min(self.gate.ceil() as usize).max(1))
    }
}

/// `SCALE_UP_WAIT_MS`: the env value as `Number.parseInt` reads it when it is
/// 0 or more, else 2 s.
pub fn scale_up_wait(value: Option<&str>) -> Duration {
    match value.and_then(crate::verbs::parse_int) {
        Some(ms) if ms >= 0.0 => Duration::from_millis(ms as u64),
        _ => Duration::from_secs(2),
    }
}

struct Set<T> {
    item: Arc<T>,
    busy: bool,
    last_busy: Instant,
    /// The set's `worker` reservation, released when the set is dropped.
    _reservation: Option<Held>,
}

struct State<T> {
    /// In the order they were made; the first is never dropped.
    sets: Vec<Set<T>>,
    /// Sets being made: counted as workers, as Node counts a spawned worker
    /// before its models load.
    starting: usize,
    /// Files admitted (`fileOwners.size`).
    files: usize,
    /// Waiting files, oldest first: ticket and time queued.
    queue: VecDeque<(u64, Instant)>,
    next_ticket: u64,
    /// `spawnDeniedReason`: a refused reservation refuses every later file
    /// for the pool's life, as Node's `denySpawn` does.
    denied: Option<String>,
}

/// The gate and the sets. Generic over what a set holds so the tests can
/// run it without models.
pub struct Pool<T> {
    make: Box<dyn Fn() -> Result<T> + Send + Sync>,
    /// `resourceBudget.reserve` for each set made after the first.
    reserve: Option<Box<dyn Fn() -> Result<Held> + Send + Sync>>,
    limits: Limits,
    state: Mutex<State<T>>,
    changed: Condvar,
    peak: AtomicUsize,
}

/// A set checked out to 1 file; dropping it frees the set and the file's
/// place at the gate.
pub struct Checkout<'a, T> {
    pool: &'a Pool<T>,
    item: Arc<T>,
}

impl<T> std::ops::Deref for Checkout<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.item
    }
}

impl<T> Drop for Checkout<'_, T> {
    fn drop(&mut self) {
        let mut st = self.pool.lock();
        st.files -= 1;
        if let Some(s) = st.sets.iter_mut().find(|s| Arc::ptr_eq(&s.item, &self.item)) {
            s.busy = false;
            s.last_busy = Instant::now();
        }
        drop(st);
        self.pool.changed.notify_all();
    }
}

impl<T> Pool<T> {
    pub fn new(first: Arc<T>, limits: Limits, make: Box<dyn Fn() -> Result<T> + Send + Sync>) -> Self {
        Pool {
            make,
            reserve: None,
            limits,
            state: Mutex::new(State {
                sets: vec![Set { item: first, busy: false, last_busy: Instant::now(), _reservation: None }],
                starting: 0,
                files: 0,
                queue: VecDeque::new(),
                next_ticket: 0,
                denied: None,
            }),
            changed: Condvar::new(),
            peak: AtomicUsize::new(0),
        }
    }

    /// Each set made after the first reserves through `reserve` first, as
    /// each Node worker reserves `WORKER_RESOURCE_RESERVE_MB` before it is
    /// forked; a refusal fails the file that asked for the set.
    pub fn reserving(mut self, reserve: Box<dyn Fn() -> Result<Held> + Send + Sync>) -> Self {
        self.reserve = Some(reserve);
        self
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// The most files admitted at once so far.
    #[cfg(test)]
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }

    /// Sets alive or being made.
    #[cfg(test)]
    pub fn sets(&self) -> usize {
        let st = self.lock();
        st.sets.len() + st.starting
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        crate::embed::lock(&self.state)
    }

    /// `scaleUpDelayMs()`, called with no set free and fewer than
    /// `maxWorkers`: zero means make one now.
    fn scale_up_delay(&self, st: &State<T>, now: Instant, live_backlog: usize) -> Duration {
        let live = st.sets.len() + st.starting;
        // Use the larger count because a dispatch snapshot can overlap the
        // pool's waiting tickets. Demand only affects scale-up, never the gate.
        if live == 0 || st.queue.len().max(live_backlog) > live * SCALE_UP_BACKLOG_PER_WORKER {
            return Duration::ZERO;
        }
        let oldest = st.queue.front().map_or(now, |q| q.1);
        (oldest + self.limits.scale_up_wait).saturating_duration_since(now)
    }

    fn admitted(&self, st: &mut State<T>) {
        st.files += 1;
        st.queue.pop_front();
        let before = self.peak.fetch_max(st.files, Ordering::SeqCst);
        if st.files > before && st.files > 1 {
            eprintln!("[gmaxd] pool: {} files embedding at once", st.files);
        }
    }

    /// Waits for this file's turn at the gate and a free set. `None` when
    /// `stop` is set first, Node's `AbortError` for a queued task.
    #[cfg(test)]
    pub fn acquire(&self, stop: &dyn Fn() -> bool) -> Result<Option<Checkout<'_, T>>> {
        self.acquire_with_backlog(stop, 0)
    }

    fn acquire_with_backlog(&self, stop: &dyn Fn() -> bool, live_backlog: usize) -> Result<Option<Checkout<'_, T>>> {
        let mut st = self.lock();
        let ticket = st.next_ticket;
        st.next_ticket += 1;
        st.queue.push_back((ticket, Instant::now()));
        loop {
            if stop() {
                st.queue.retain(|q| q.0 != ticket);
                drop(st);
                self.changed.notify_all();
                return Ok(None);
            }
            if let Some(reason) = st.denied.clone() {
                st.queue.retain(|q| q.0 != ticket);
                drop(st);
                self.changed.notify_all();
                return Err(anyhow::anyhow!(reason));
            }
            let mut wait = STOP_CHECK;
            if st.queue.front().is_some_and(|q| q.0 == ticket) && (st.files as f64) < self.limits.gate {
                if let Some(s) = st.sets.iter_mut().find(|s| !s.busy) {
                    s.busy = true;
                    let item = s.item.clone();
                    self.admitted(&mut st);
                    drop(st);
                    self.changed.notify_all();
                    return Ok(Some(Checkout { pool: self, item }));
                }
                if st.sets.len() + st.starting < self.limits.max_workers {
                    let delay = self.scale_up_delay(&st, Instant::now(), live_backlog);
                    if delay.is_zero() {
                        st.starting += 1;
                        self.admitted(&mut st);
                        let n = st.sets.len() + st.starting;
                        drop(st);
                        self.changed.notify_all();
                        let reserved = self.reserve.as_ref().map(|r| r()).transpose();
                        let refused = reserved.as_ref().err().map(|e| format!("{e:#}"));
                        let made = reserved.and_then(|held| (self.make)().map(|item| (item, held)));
                        let mut st = self.lock();
                        st.starting -= 1;
                        if let Some(reason) = refused
                            && st.denied.is_none()
                        {
                            eprintln!("[pool] {reason}");
                            st.denied = Some(reason);
                        }
                        return match made {
                            Ok((item, held)) => {
                                eprintln!(
                                    "[gmaxd] pool: session set {n} of {} started ({} threads)",
                                    self.limits.max_workers, self.limits.threads
                                );
                                let item = Arc::new(item);
                                st.sets.push(Set { item: item.clone(), busy: true, last_busy: Instant::now(), _reservation: held });
                                Ok(Some(Checkout { pool: self, item }))
                            }
                            Err(e) => {
                                st.files -= 1;
                                drop(st);
                                self.changed.notify_all();
                                Err(e)
                            }
                        };
                    }
                    wait = wait.min(delay);
                }
            }
            st = self.changed.wait_timeout(st, wait).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// `reapIdleWorkers()`: sets idle for more than 60 s are dropped, oldest
    /// idle first, keeping the first.
    pub fn reap(&self, now: Instant) -> usize {
        let mut st = self.lock();
        let before = st.sets.len();
        let mut i = 1;
        while i < st.sets.len() {
            let s = &st.sets[i];
            if !s.busy && now.saturating_duration_since(s.last_busy) > IDLE_TIMEOUT {
                st.sets.remove(i);
            } else {
                i += 1;
            }
        }
        let reaped = before - st.sets.len();
        if reaped > 0 {
            eprintln!("[gmaxd] pool: {reaped} idle session sets dropped, {} remaining", st.sets.len());
        }
        reaped
    }
}

pub type EmbedderPool = Pool<Embedder>;

static POOL: OnceLock<Arc<EmbedderPool>> = OnceLock::new();

/// Makes the serving process's pool around its first embedder and starts
/// the reaper.
pub fn install(first: Arc<Embedder>, models: &Path, limits: Limits) -> Arc<EmbedderPool> {
    let models: PathBuf = models.to_path_buf();
    let base = first.clone();
    let pool = Pool::new(first, limits, Box::new(move || base.sibling(&models, limits.threads)));
    let pool = Arc::new(pool.reserving(Box::new(|| {
        crate::cli::admin::budget::hold(WORKER_RESOURCE_RESERVE_MB, "worker").map_err(|e| anyhow::anyhow!("Worker spawn denied: {e}"))
    })));
    let installed = POOL.get_or_init(|| pool).clone();
    let weak: Weak<EmbedderPool> = Arc::downgrade(&installed);
    let _ = std::thread::Builder::new().name("gmaxd-pool-reaper".into()).spawn(move || {
        loop {
            std::thread::sleep(IDLE_TIMEOUT);
            let Some(pool) = weak.upgrade() else { return };
            pool.reap(Instant::now());
        }
    });
    eprintln!(
        "[gmaxd] pool: window {} files, gate {} files, up to {} session sets of {} threads",
        limits.window, limits.gate, limits.max_workers, limits.threads
    );
    installed
}

pub fn installed() -> Option<Arc<EmbedderPool>> {
    POOL.get().cloned()
}

/// The serving daemon's embed mode and dense backend, read once from the
/// global config at start as Node's `activeConfig` is: an embed mode other
/// than `cpu` asks the MLX sidecar first (`embed/mlx.rs`), as Node's workers do.
static DENSE: OnceLock<(String, Option<crate::embed::mlx::Backend>)> = OnceLock::new();
static MLX: crate::embed::mlx::Client = crate::embed::mlx::Client::new();
static MLX_WARNED: AtomicBool = AtomicBool::new(false);

pub fn set_dense(config: &serde_json::Map<String, Value>) {
    let _ = DENSE.set((crate::cli::embed_local::embed_mode(config), crate::cli::embed_local::dense_backend(config)));
}

/// `workerPool.embedMode`: `cpu` in a process that never called [`set_dense`].
pub fn embed_mode() -> &'static str {
    DENSE.get().map_or("cpu", |d| d.0.as_str())
}

/// The MLX client and backend a daemon's files and queries embed on first.
pub fn mlx() -> Option<(&'static crate::embed::mlx::Client, &'static crate::embed::mlx::Backend)> {
    DENSE.get().and_then(|d| d.1.as_ref()).map(|b| (&MLX, b))
}

fn process_on(
    embedder: &Arc<Embedder>,
    abs_path: &str,
    project_root: &str,
    reusable_keys: Option<&HashSet<String>>,
    stop: &dyn Fn() -> bool,
) -> Result<FileResult, WorkerError> {
    match mlx() {
        Some((client, backend)) => {
            crate::index::worker::process_mlx(embedder, abs_path, project_root, reusable_keys, stop, client, backend, &MLX_WARNED)
        }
        None => EmbedWorker { embedder: embedder.clone() }.process_file_until(abs_path, project_root, reusable_keys, stop),
    }
}

/// The worker a sync or a watcher runs files on: through the installed pool,
/// else on `embedder` alone (a process with no pool).
pub struct PoolWorker {
    pub pool: Option<Arc<EmbedderPool>>,
    pub embedder: Arc<Embedder>,
}

impl PoolWorker {
    pub fn new(embedder: Arc<Embedder>) -> Self {
        PoolWorker { pool: installed(), embedder }
    }
}

impl Worker for PoolWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        self.process_watched_file(abs_path, project_root, reusable_keys, 0, stop)
    }

    fn process_watched_file(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        live_backlog: usize,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        let Some(pool) = &self.pool else {
            return process_on(&self.embedder, abs_path, project_root, reusable_keys, stop);
        };
        let set = match pool.acquire_with_backlog(stop, live_backlog) {
            Ok(Some(set)) => set,
            Ok(None) => return Err(WorkerError::Failed("Aborted".into())),
            Err(e) => return Err(WorkerError::Failed(format!("{e:#}"))),
        };
        process_on(&set.item, abs_path, project_root, reusable_keys, stop)
    }

    fn shared(&self) -> Option<Arc<dyn Worker + Send + Sync>> {
        Some(Arc::new(PoolWorker { pool: self.pool.clone(), embedder: self.embedder.clone() }))
    }
}

#[cfg(test)]
mod tests;
