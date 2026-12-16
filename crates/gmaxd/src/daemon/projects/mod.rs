//! Several projects in 1 daemon: which projects are watched, why, and how
//! each one is doing.
//!
//! - [`leases`]: `watch-leases.ts`, who wants which project watched.
//! - [`health`]: `WatcherManager.health(root)`, shared with the daemon.
//! - [`Projects`]: the daemon's side of `WatcherManager` and of `Daemon`'s
//!   `watchProject`, `requestWatch`, `releaseWatch`, `sweepWatchLeases` and
//!   startup step 8. Each watched project runs its own watcher thread
//!   (`crate::serve_watch`) with its own stop flag; every thread writes
//!   through 1 MetaCache handle, opened from `<home>/cache/meta.lmdb` (or a
//!   given path) on first use, which the index command reuses.
//!
//! The IPC commands (`watch`, `unwatch`, `status`) are not here; they call
//! these methods. Methods that start or stop a watcher block until it is
//! ready or joined, so an async caller runs them on a blocking thread.

pub mod health;
pub mod index_state;
pub mod leases;

use crate::embed::Embedder;
use crate::generation::project::ProjectGeneration;
use crate::generation::registry::load_registry;
use crate::meta::MetaCache;
use crate::serve_watch::{self, OnCommit};
use crate::daemon::watcher_store::WatcherStore;
use crate::walk::watch::hold::WriteHold;
use anyhow::{Result, anyhow};
use health::ProjectHealth;
use leases::{LeaseRequest, WatchLease, WatchLeases};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// `GMAX_WATCH_ALL=1`: every indexed project is watched for the daemon's
/// whole life, leases or not.
pub fn watch_all() -> bool {
    std::env::var("GMAX_WATCH_ALL").as_deref() == Ok("1")
}

/// `HEARTBEAT_INTERVAL_MS`: how often the daemon sweeps dead leases.
pub const SWEEP_INTERVAL_MS: u64 = 60 * 1000;

pub struct ProjectsConfig {
    /// `PATHS.globalRoot`: the registry, the leases file and the cache.
    pub home: PathBuf,
    pub store_dir: String,
    /// The MetaCache file; `<home>/cache/meta.lmdb` when `None`.
    pub meta_path: Option<String>,
    /// The mark written on each entry; the configured generation's when `None`.
    pub generation_mark: Option<String>,
    pub embedder: Arc<Embedder>,
    /// `null` for a daemon whose leases live only in memory.
    pub leases_file: Option<PathBuf>,
    /// The watcher store each watch registers in and an unwatch clears.
    pub watchers: Option<Arc<WatcherStore>>,
}

/// Called on a watcher thread after each committed write.
pub type CommitHook = Arc<dyn Fn() + Send + Sync>;

struct Watched {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<()>>,
    hold: Arc<WriteHold>,
}

pub struct Projects {
    config: ProjectsConfig,
    on_commit: CommitHook,
    meta: Mutex<Option<Arc<MetaCache>>>,
    /// `processors`: the roots with a running watcher.
    watched: Mutex<HashMap<String, Watched>>,
    /// Health per root, kept across an unwatch as Node keeps its counters.
    health: Mutex<HashMap<String, Arc<ProjectHealth>>>,
    leases: Mutex<WatchLeases>,
    /// Serializes watch and unwatch, as `pendingOps` keeps 1 per root.
    ops: Mutex<()>,
    /// Roots watched for the daemon's whole life (`serve --watch --root`),
    /// wanted whatever the leases say.
    for_life: Mutex<std::collections::HashSet<String>>,
    /// The daemon is paused (`pausedReason !== null`): nothing is watched.
    paused: AtomicBool,
    /// Shutdown has closed watcher admission and signalled existing watchers.
    stopping: AtomicBool,
    /// `WatcherManager.paused`: every watcher's writes are held, with this
    /// grace (`pauseAll(graceMs)`).
    held: Mutex<Option<u64>>,
}

impl Projects {
    pub fn new(config: ProjectsConfig, on_commit: CommitHook) -> Self {
        let leases = Mutex::new(WatchLeases::new(config.leases_file.clone()));
        Projects {
            config,
            on_commit,
            meta: Mutex::new(None),
            watched: Mutex::new(HashMap::new()),
            health: Mutex::new(HashMap::new()),
            leases,
            ops: Mutex::new(()),
            for_life: Mutex::new(Default::default()),
            paused: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            held: Mutex::new(None),
        }
    }

    pub fn home(&self) -> &std::path::Path {
        &self.config.home
    }

    /// `unregisterWatcherByRoot(root)`, once the root's watcher has ended.
    fn unregister(&self, root: &str) {
        if let Some(store) = &self.config.watchers {
            store.unregister_root(root);
        }
    }

    /// The daemon's MetaCache, opened on first use.
    pub fn meta(&self) -> Result<Arc<MetaCache>> {
        let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = meta.as_ref() {
            return Ok(m.clone());
        }
        let path = match &self.config.meta_path {
            Some(p) => p.clone(),
            None => self.config.home.join("cache").join("meta.lmdb").to_string_lossy().into_owned(),
        };
        let opened = Arc::new(crate::index::cli::open_meta(&path)?);
        *meta = Some(opened.clone());
        Ok(opened)
    }

    /// The store every watcher writes into.
    pub fn store_dir(&self) -> &str {
        &self.config.store_dir
    }

    /// The daemon's 1 embedder, shared by every watcher and the query encoder.
    pub fn embedder(&self) -> Arc<Embedder> {
        self.config.embedder.clone()
    }

    /// The mark written on each MetaCache entry: the one given at start, else
    /// the configured generation's (an error when the embedder does not run it).
    pub fn generation_mark(&self) -> Result<String> {
        match &self.config.generation_mark {
            Some(m) => Ok(m.clone()),
            None => crate::generation::configured_mark(&self.config.home),
        }
    }

    fn health_of(&self, root: &str) -> Arc<ProjectHealth> {
        let mut all = self.health.lock().unwrap_or_else(|e| e.into_inner());
        all.entry(root.to_string()).or_insert_with(|| Arc::new(ProjectHealth::new(root))).clone()
    }

    pub fn is_watched(&self, root: &str) -> bool {
        self.watched.lock().unwrap_or_else(|e| e.into_inner()).contains_key(root)
    }

    pub fn watched_roots(&self) -> Vec<String> {
        let mut roots: Vec<String> = self.watched.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        roots.sort();
        roots
    }

    /// The root's health, if it was ever watched in this daemon.
    pub fn health(&self, root: &str) -> Option<Value> {
        self.health.lock().unwrap_or_else(|e| e.into_inner()).get(root).map(|h| h.to_json())
    }

    /// `Daemon.indexState(root)` for a root whose registry status is `status`.
    pub fn index_state(&self, root: &str, status: Option<&str>) -> Value {
        let health = self.health_handle(root).map(|h| h.snapshot());
        let mut state = index_state::index_state(health, self.is_watched(root), status);
        index_state::with_migration(&mut state, crate::daemon::migration::snapshot(root));
        if self.paused.load(Ordering::SeqCst) {
            index_state::paused(&mut state);
        }
        state
    }

    /// The root's shared health handle, if it was ever watched.
    pub fn health_handle(&self, root: &str) -> Option<Arc<ProjectHealth>> {
        self.health.lock().unwrap_or_else(|e| e.into_inner()).get(root).cloned()
    }

    /// How many of the root's catch-up runs have settled so far; taken
    /// before a watch, it is the mark [`Projects::wait_catchups`] waits past.
    pub fn settled_catchups(&self, root: &str) -> u64 {
        self.health_handle(root).map_or(0, |h| h.snapshot().settled_catchups)
    }

    /// `catchupAll(roots)`: blocks until each root's catch-up run has settled
    /// past its mark, its watcher has gone, or the daemon pauses or stops.
    /// Node runs the roots one after another; their watchers here scan side
    /// by side.
    pub fn wait_catchups(&self, marks: &[(String, u64)]) {
        for (root, mark) in marks {
            while self.settled_catchups(root) <= *mark
                && self.is_watched(root)
                && !self.paused.load(Ordering::SeqCst)
                && !crate::daemon::pressure::stopping()
            {
                self.reap();
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    }

    /// `WatcherManager.watchProject`: start the root's watcher if it has
    /// none, and return once its store is ready. An indexed project on a
    /// stale generation is refused (`watchProjectWithinOperation`), on the
    /// watcher thread.
    pub fn watch(&self, root: &str) -> Result<()> {
        let _op = self.ops.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopping.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.reap();
        // `watchProjectWithinOperation`: a paused daemon watches nothing,
        // whichever operation asks (a re-watch after optimize or repair).
        if self.paused.load(Ordering::SeqCst) || self.is_watched(root) {
            return Ok(());
        }
        if crate::walk::private::blocked(root) {
            return Err(anyhow!(crate::walk::private::REFUSAL));
        }
        if crate::generation::registry::get_project(self.home(), root)?.is_some_and(|p| p.status.as_deref() == Some("registered")) {
            return Ok(());
        }
        let stop = Arc::new(AtomicBool::new(false));
        // A processor made while the manager holds writes starts held.
        let hold = WriteHold::new(*self.held.lock().unwrap_or_else(|e| e.into_inner()));
        let health = self.health_of(root);
        health.mark_catchup_running();
        let result = (|| {
            let watcher = serve_watch::spawn(serve_watch::WatchOptions {
                root: root.to_string(),
                store_dir: self.config.store_dir.clone(),
                meta: self.meta()?,
                generation_mark: Some(self.generation_mark()?),
                embedder: self.config.embedder.clone(),
                stop: stop.clone(),
                health: health.clone(),
                hold: hold.clone(),
                store: self.config.watchers.clone(),
                home: self.config.home.clone(),
            })?;
            let mut watched = self.watched.lock().unwrap_or_else(|e| e.into_inner());
            let stopping = self.stopping.load(Ordering::SeqCst);
            if stopping {
                hold.close(&stop);
            }
            let hook = self.on_commit.clone();
            let on_commit: OnCommit = Box::new(move || hook());
            let thread = watcher.start(on_commit)?;
            watched.insert(root.to_string(), Watched { stop, thread, hold });
            if !stopping {
                eprintln!("[daemon] Watching {root}");
            }
            Ok::<_, anyhow::Error>(())
        })();
        if result.is_err() {
            health.unwatched();
        }
        result
    }

    /// `WatcherManager.unwatchProject`: cancel the root's running batch, stop
    /// its watcher and wait for it. Its recovery evidence and queue go;
    /// its counters stay.
    pub fn unwatch(&self, root: &str) -> Result<()> {
        let _op = self.ops.lock().unwrap_or_else(|e| e.into_inner());
        let Some(w) = self.watched.lock().unwrap_or_else(|e| e.into_inner()).remove(root) else {
            return Ok(());
        };
        let joined = join(root, w);
        if let Some(h) = self.health_handle(root) {
            h.unwatched();
        }
        self.unregister(root);
        eprintln!("[daemon] Unwatched {root}");
        joined
    }

    /// Drops the watchers whose thread ended on its own (an error), so a
    /// later watch starts afresh. Returns their roots and outcomes.
    pub fn reap(&self) -> Vec<(String, Result<()>)> {
        let ended: Vec<String> = {
            let watched = self.watched.lock().unwrap_or_else(|e| e.into_inner());
            watched.iter().filter(|(_, w)| w.thread.is_finished()).map(|(r, _)| r.clone()).collect()
        };
        let mut out = Vec::new();
        for root in ended {
            if let Some(w) = self.watched.lock().unwrap_or_else(|e| e.into_inner()).remove(&root) {
                let result = join(&root, w);
                if let Err(e) = &result {
                    eprintln!("[daemon] watcher for {root} ended: {e:#}");
                }
                if let Some(h) = self.health_handle(&root) {
                    h.unwatched();
                }
                self.unregister(&root);
                out.push((root, result));
            }
        }
        out
    }

    /// `pauseAll(graceMs)`: hold every watcher's store writes and keep its
    /// subscription. Each stops starting batches, has a running batch
    /// cancelled (grace 0) or given its grace, has a running catch-up
    /// aborted (it runs once more on resume) and releases its shared store
    /// lease; this returns once every watcher holds, has ended or is
    /// stopping. Returns the roots watched.
    pub fn pause_all(&self, grace_ms: u64) -> Vec<String> {
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = Some(grace_ms);
        let all: Vec<(String, Arc<WriteHold>, Arc<AtomicBool>)> = {
            let watched = self.watched.lock().unwrap_or_else(|e| e.into_inner());
            watched.iter().map(|(r, w)| (r.clone(), w.hold.clone(), w.stop.clone())).collect()
        };
        for (_, hold, _) in &all {
            hold.request(grace_ms);
        }
        for (_, hold, stop) in &all {
            hold.wait_held(stop);
        }
        let mut roots: Vec<String> = all.into_iter().map(|(r, _, _)| r).collect();
        roots.sort();
        roots
    }

    /// `isPaused`: the watchers' writes are held.
    pub fn is_held(&self) -> bool {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// `resumePaused()`: every watcher takes its lease back and resumes; a
    /// catch-up the hold interrupted or that was asked for meanwhile runs.
    pub fn resume_paused(&self) {
        if self.held.lock().unwrap_or_else(|e| e.into_inner()).take().is_none() {
            return;
        }
        for w in self.watched.lock().unwrap_or_else(|e| e.into_inner()).values() {
            w.hold.release();
        }
    }

    /// `quiesceAll()`: the hold cleared and every watcher stopped.
    pub fn quiesce_all(&self) -> Vec<String> {
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let roots = self.watched_roots();
        for root in &roots {
            if let Err(e) = self.unwatch(root) {
                eprintln!("[daemon] Failed to unwatch {root}: {e:#}");
            }
        }
        roots
    }

    /// Stops every watcher and waits for them all, so the last handle on the
    /// MetaCache drops and its closing sync runs. The hold is cleared, as
    /// `teardown` clears `paused`.
    pub fn stop_all(&self) -> Result<()> {
        let _op = self.ops.lock().unwrap_or_else(|e| e.into_inner());
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let all: Vec<(String, Watched)> = self.watched.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (_, w) in &all {
            close(w);
        }
        let mut first_err = None;
        for (root, w) in all {
            if let Err(e) = join(&root, w) {
                first_err.get_or_insert(e);
            }
            if let Some(h) = self.health_handle(&root) {
                h.unwatched();
            }
            self.unregister(&root);
            eprintln!("[daemon] Unwatched {root}");
        }
        *self.meta.lock().unwrap_or_else(|e| e.into_inner()) = None;
        first_err.map_or(Ok(()), Err)
    }

    /// Stop watcher admission and signal every watcher before other daemon
    /// tasks drain. `stop_all` joins them and releases the shared MetaCache.
    pub fn begin_shutdown(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        for watcher in self.watched.lock().unwrap_or_else(|e| e.into_inner()).values() {
            close(watcher);
        }
    }

    /// `shouldWatch(root)`.
    pub fn should_watch(&self, root: &str) -> bool {
        watch_all()
            || self.for_life.lock().unwrap_or_else(|e| e.into_inner()).contains(root)
            || self.leases.lock().unwrap_or_else(|e| e.into_inner()).is_wanted(root)
    }

    /// Watches `root` for the daemon's whole life: a lease sweep or release
    /// never unwatches it (`serve --watch --root`, which gmaxd adds; Node has
    /// no such root).
    pub fn watch_for_life(&self, root: &str) -> Result<()> {
        if crate::walk::private::blocked(root) {
            return Err(anyhow!(crate::walk::private::REFUSAL));
        }
        self.for_life.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_string());
        self.watch(root)
    }

    /// `pauseWork`: from now on a lease is taken but nothing is watched.
    pub fn set_paused(&self) {
        self.paused.store(true, Ordering::SeqCst);
    }

    /// `Daemon.watchProject`: watched only while something wants it and the
    /// daemon is not paused.
    pub fn watch_if_wanted(&self, root: &str) -> Result<()> {
        if self.stopping.load(Ordering::SeqCst) || self.paused.load(Ordering::SeqCst) || !self.should_watch(root) {
            return Ok(());
        }
        ProjectGeneration::embedder(self.config.home.clone()).refuse_stale_watch(root)?;
        self.watch(root)
    }

    /// `requestWatch`: take or renew the lease, then watch the root.
    pub fn request_watch(&self, root: &str, lease: &LeaseRequest) -> Result<()> {
        if crate::walk::private::blocked(root) {
            return Err(anyhow!(crate::walk::private::REFUSAL));
        }
        if crate::generation::registry::get_project(self.home(), root)?.is_some_and(|p| p.status.as_deref() == Some("registered")) {
            return Err(anyhow!("Registered without indexing. Run gmax index to start indexing."));
        }
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).acquire(root, lease);
        if self.paused.load(Ordering::SeqCst) || self.is_watched(root) {
            return Ok(());
        }
        self.watch_if_wanted(root)
    }

    /// `releaseWatch`: drop the holder's lease (every lease when `None`) and
    /// unwatch once nothing wants the root.
    pub fn release_watch(&self, root: &str, holder: Option<&str>) -> Result<()> {
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).release(root, holder);
        if self.should_watch(root) || !self.is_watched(root) {
            return Ok(());
        }
        self.unwatch(root)
    }

    /// `leaseForCli`: a short lease for a CLI add or index.
    pub fn lease_for_cli(&self, root: &str) {
        if crate::walk::private::blocked(root) {
            return;
        }
        let req = LeaseRequest { holder: "cli".into(), ttl_ms: leases::DEFAULT_LEASE_TTL_MS, ..Default::default() };
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).acquire(root, &req);
    }

    /// `listWatchLeases`.
    pub fn list_leases(&self) -> Vec<WatchLease> {
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).list()
    }

    /// `sweepWatchLeases`: unwatch the projects whose last lease expired or
    /// whose holder exited. Returns the roots unwatched.
    pub fn sweep(&self) -> Vec<String> {
        if watch_all() {
            return Vec::new();
        }
        let dropped = self.leases.lock().unwrap_or_else(|e| e.into_inner()).sweep();
        let mut out = Vec::new();
        for root in dropped {
            if !self.is_watched(&root) || self.should_watch(&root) {
                continue;
            }
            eprintln!("[daemon] No session holds {} any more \u{2014} unwatching", crate::walk::node_path::basename(&root));
            match self.unwatch(&root) {
                Ok(()) => out.push(root),
                Err(e) => eprintln!("[daemon] Failed to unwatch {}: {e:#}", crate::walk::node_path::basename(&root)),
            }
        }
        out
    }

    /// Startup step 8: load the leases, then watch every registered project
    /// that is `indexed` and wanted, skipping a root that is not there.
    /// A project that fails to watch is logged and skipped. Returns the roots
    /// watched.
    pub fn watch_leased(&self) -> Result<Vec<String>> {
        let all = load_registry(&self.config.home)?;
        self.leases.lock().unwrap_or_else(|e| e.into_inner()).load();
        let indexed: Vec<String> = all
            .iter()
            .filter(|p| p.status.as_deref() == Some("indexed") && self.should_watch(&p.root))
            .map(|p| p.root.clone())
            .collect();
        eprintln!(
            "[daemon] Watching {} of {} registered projects{}",
            indexed.len(),
            all.len(),
            if watch_all() { " (GMAX_WATCH_ALL=1)" } else { " (leased by active sessions)" }
        );
        let mut watched = Vec::new();
        for root in indexed {
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            if !std::path::Path::new(&root).exists() {
                eprintln!("[daemon] Skipping {} \u{2014} the folder is not there", crate::walk::node_path::basename(&root));
                continue;
            }
            match self.watch_if_wanted(&root) {
                Ok(()) => watched.push(root),
                Err(e) => eprintln!("[daemon] Failed to watch {}: {e:#}", crate::walk::node_path::basename(&root)),
            }
        }
        Ok(watched)
    }
}

/// `processor.close()` then the stop: the running batch is cancelled, its
/// unfinished files requeued, as Node's unwatch and shutdown cancel it.
fn close(w: &Watched) {
    w.hold.close(&w.stop);
}

fn join(root: &str, w: Watched) -> Result<()> {
    close(&w);
    match w.thread.join() {
        Ok(result) => result,
        Err(_) => Err(anyhow!("the watcher thread for {root} panicked")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn shutdown_closes_watcher_admission_before_joining_the_current_watchers() {
        let unusable_home = std::env::current_exe().unwrap();
        let projects = Projects::new(
            ProjectsConfig {
                store_dir: unusable_home.to_string_lossy().into_owned(),
                home: unusable_home,
                meta_path: None,
                generation_mark: None,
                embedder: Arc::new(Embedder::deferred(Path::new(""), Path::new(""), 1)),
                leases_file: None,
                watchers: None,
            },
            Arc::new(|| {}),
        );
        let root = "/watched".to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let hold = WriteHold::new(None);
        let stopped = stop.clone();
        let (finish, finishing) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            finishing.recv_timeout(Duration::from_secs(2))?;
            assert!(stopped.load(Ordering::SeqCst));
            Ok(())
        });
        projects.watched.lock().unwrap().insert(root.clone(), Watched { stop: stop.clone(), thread, hold });

        projects.begin_shutdown();
        assert!(stop.load(Ordering::SeqCst));
        assert!(projects.is_watched(&root), "shutdown still has to join the watcher");
        projects.watch("/new-watch").unwrap();
        assert_eq!(projects.watched_roots(), vec![root]);
        finish.send(()).unwrap();
        projects.stop_all().unwrap();
        assert!(projects.watched_roots().is_empty());
    }
}

