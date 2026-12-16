//! A watched project's watcher thread: the watcher and the real processor
//! index 1 root into the served store while search runs on the socket, as
//! each of the Node daemon's per-project processors does beside its search.
//! `crate::daemon::projects` starts 1 per watched project.
//!
//! The watcher runs on its own OS thread, since the queue, the file policy
//! and the processor are single-threaded (`Rc`, `RefCell`, a runtime of their
//! own). Every project's processor writes through the daemon's 1 MetaCache
//! handle (LMDB allows 1 environment per file per process), stops on its own
//! flag and reports its health to the daemon. The processor holds a shared store lease from before the first
//! search until the watcher stops, and creates the table first if the store
//! has none (`ensureTable`), so the search side can open it. After each
//! committed write the processor calls back, and the search store is opened
//! again at the new version before the batch's line is printed, so a search
//! sent after a batch line sees that batch.
//!
//! Differs from Node: each processor opens its own table handle and store
//! lease marker (Node's share 1 `VectorDB`); the full-text index is not
//! built or refreshed here, so a store that has none searches without full
//! text, as Node's search does while that index is missing.

use crate::daemon::projects::health::ProjectHealth;
use crate::daemon::watcher_store::{Recorder, WatcherStore};
use crate::embed::Embedder;
use crate::index::processor::IndexProcessor;
use crate::meta::MetaCache;
use crate::walk::policy::ProjectFilePolicy;
use crate::walk::watch::cli;
use crate::walk::watch::hold::WriteHold;
use anyhow::{Result, anyhow};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

/// What the watcher thread needs.
pub struct WatchOptions {
    pub root: String,
    pub store_dir: String,
    /// The daemon's MetaCache, shared by every project.
    pub meta: Arc<MetaCache>,
    /// `embeddingGenerationMark(pool.generation)` written on each entry.
    pub generation_mark: Option<String>,
    pub embedder: Arc<Embedder>,
    /// Set to stop this project's watcher after its current batch.
    pub stop: Arc<AtomicBool>,
    pub health: Arc<ProjectHealth>,
    /// The daemon's write hold for this project (`pauseAll`).
    pub hold: Arc<WriteHold>,
    /// The watcher store this watch registers in, if the daemon keeps one.
    pub store: Option<Arc<WatcherStore>>,
    /// The daemon's home, whose registry entry each reindex rewrites.
    pub home: PathBuf,
}

/// Called after each committed write, on the watcher thread.
pub type OnCommit = Box<dyn FnMut() + Send>;

pub struct Watcher {
    pub thread: JoinHandle<Result<()>>,
    go: SyncSender<OnCommit>,
}

impl Watcher {
    /// Hands the watcher its commit callback and lets it subscribe and
    /// catch up.
    pub fn start(self, on_commit: OnCommit) -> Result<JoinHandle<Result<()>>> {
        match self.go.send(on_commit) {
            Ok(()) => Ok(self.thread),
            Err(_) => match self.thread.join() {
                Ok(Err(e)) => Err(e),
                _ => Err(anyhow!("the watcher thread ended before it started")),
            },
        }
    }
}

/// Starts the watcher thread and waits until its store is ready to open:
/// the lease is held, the MetaCache is open and the table exists.
pub fn spawn(options: WatchOptions) -> Result<Watcher> {
    if crate::walk::private::blocked(&options.root) {
        anyhow::bail!(crate::walk::private::REFUSAL);
    }
    let (ready_tx, ready_rx) = sync_channel::<Result<(), String>>(1);
    let (go_tx, go_rx) = sync_channel::<OnCommit>(1);
    let thread = std::thread::Builder::new()
        .name(format!("gmaxd-watch:{}", crate::walk::node_path::basename(&options.root)))
        .spawn(move || watch_thread(options, ready_tx, go_rx))?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Watcher { thread, go: go_tx }),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(anyhow!("{e}"))
        }
        Err(_) => match thread.join() {
            Ok(Err(e)) => Err(e),
            _ => Err(anyhow!("the watcher thread ended before its store was ready")),
        },
    }
}

/// Marks the hold's thread ended however the thread ends.
struct Ended(Arc<WriteHold>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.ended();
    }
}

fn watch_thread(options: WatchOptions, ready: SyncSender<Result<(), String>>, go: Receiver<OnCommit>) -> Result<()> {
    let WatchOptions { root, store_dir, meta, generation_mark, embedder, stop, health, hold, store, home } = options;
    let _ended = Ended(hold.clone());
    let opened = (|| {
        let policy = Rc::new(ProjectFilePolicy::new(&root));
        let worker = crate::index::pool::PoolWorker::new(embedder);
        // watchProjectWithinOperation: a stale project is not watched.
        let generation = crate::generation::project::ProjectGeneration::for_mark(generation_mark.as_deref());
        generation.as_ref().map_or(Ok(()), |g| g.refuse_stale_watch(&root))?;
        let proc = IndexProcessor::new(policy.clone(), &store_dir, worker, Box::new(meta), generation, generation_mark)?;
        proc.block_on(proc.table().ensure_table())?;
        Ok::<_, anyhow::Error>((policy, proc))
    })();
    let (policy, mut proc) = match opened {
        Ok(v) => v,
        Err(e) => {
            let _ = ready.send(Err(format!("{e:#}")));
            return Err(e);
        }
    };
    let _ = ready.send(Ok(()));
    let Ok(on_commit) = go.recv() else { return proc.close() };
    proc.set_on_commit(on_commit);
    proc.set_registry_home(home);
    let recorder = store.map(|store| Recorder::new(health.clone(), store));
    let observer: &dyn cli::WatchObserver = match &recorder {
        Some(r) => r,
        None => health.as_ref(),
    };
    let observer = crate::daemon::migration::observer::Observer::new(&root, observer);
    let outcome = cli::run_held(&root, policy, &mut proc, &stop, &observer, Some(&hold));
    let closed = proc.close();
    outcome.and(closed)
}
