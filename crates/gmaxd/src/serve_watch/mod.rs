//! `gmaxd serve --watch 1 --root <dir> --meta <meta.lmdb>`: the watcher and
//! the real processor index `<dir>` into the served store while search runs
//! on the socket, as the Node daemon's watcher does beside its search.
//!
//! The watcher runs on its own OS thread, since the queue, the file policy
//! and the processor are single-threaded (`Rc`, `RefCell`, a runtime of their
//! own). The processor holds a shared store lease from before the first
//! search until the watcher stops, and creates the table first if the store
//! has none (`ensureTable`), so the search side can open it. After each
//! committed write the processor calls back, and the search store is opened
//! again at the new version before the batch's line is printed, so a search
//! sent after a batch line sees that batch.
//!
//! Differs from Node: 1 watched root per process (Node's daemon runs a
//! processor per registered project); the MetaCache path is always given
//! (Node's is `cache/meta.lmdb` under `GMAX_HOME`); the full-text index is
//! not built or refreshed here, so a store that has none searches without
//! full text, as Node's search does while that index is missing.

use crate::embed::Embedder;
use crate::index::cli::open_meta;
use crate::index::processor::IndexProcessor;
use crate::index::worker::EmbedWorker;
use crate::walk::policy::ProjectFilePolicy;
use crate::walk::watch::cli;
use anyhow::{Result, anyhow};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

/// What the watcher thread needs.
pub struct WatchOptions {
    pub root: String,
    pub store_dir: String,
    pub meta_path: String,
    /// `embeddingGenerationMark(pool.generation)` written on each entry.
    pub generation_mark: Option<String>,
    pub embedder: Arc<Embedder>,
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
    pub fn start(&self, on_commit: OnCommit) -> Result<()> {
        self.go.send(on_commit).map_err(|_| anyhow!("the watcher thread ended before it started"))
    }
}

/// Starts the watcher thread and waits until its store is ready to open:
/// the lease is held, the MetaCache is open and the table exists.
pub fn spawn(options: WatchOptions) -> Result<Watcher> {
    let (ready_tx, ready_rx) = sync_channel::<Result<(), String>>(1);
    let (go_tx, go_rx) = sync_channel::<OnCommit>(1);
    let thread = std::thread::Builder::new()
        .name("gmaxd-watch".into())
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

fn watch_thread(options: WatchOptions, ready: SyncSender<Result<(), String>>, go: Receiver<OnCommit>) -> Result<()> {
    let WatchOptions { root, store_dir, meta_path, generation_mark, embedder } = options;
    let opened = (|| {
        let policy = Rc::new(ProjectFilePolicy::new(&root));
        let meta = open_meta(&meta_path)?;
        let worker = EmbedWorker { embedder };
        let proc = IndexProcessor::new(policy.clone(), &store_dir, worker, Box::new(meta), None, generation_mark)?;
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
    let outcome = cli::run(&root, policy, &mut proc);
    let closed = proc.close();
    outcome.and(closed)
}
