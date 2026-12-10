//! What the migration tracker takes from a watched project, through its
//! watcher's observer: `WatcherManager.failedPaths(root)` (the files whose
//! automatic retries ran out, kept for the watch's life as
//! `terminalFailures` is until the unwatch) and `onWorkSettled`, called
//! after a batch settles and after a catch-up scan ends.

use crate::walk::watch::cli::{StoreEvent, WatchObserver};
use crate::walk::watch::queue::Progress;
use crate::walk::watch::recovery::{ScanOutcome, WatcherRecoveryState};
use serde_json::Value;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

static FAILED: LazyLock<Mutex<HashMap<String, HashSet<String>>>> = LazyLock::new(Default::default);

fn failed() -> std::sync::MutexGuard<'static, HashMap<String, HashSet<String>>> {
    FAILED.lock().unwrap_or_else(|e| e.into_inner())
}

/// `failedPaths(root)`.
pub fn failed_paths(root: &str) -> HashSet<String> {
    failed().get(root).cloned().unwrap_or_default()
}

/// Wraps a watch's observer: every call passes through, the terminal
/// failures are kept, and the tracker is scheduled where Node's
/// `onWorkSettled` runs. A scan's end schedules at the step's last call, so
/// the count reads the catch-up run settled, as Node's timer runs after
/// `runCatchup`'s `finally`.
pub struct Observer<'a> {
    root: String,
    inner: &'a dyn WatchObserver,
    scanned: Cell<bool>,
}

impl<'a> Observer<'a> {
    pub fn new(root: &str, inner: &'a dyn WatchObserver) -> Self {
        Observer { root: root.to_string(), inner, scanned: Cell::new(false) }
    }
}

impl Drop for Observer<'_> {
    /// The watch ended: its failures go (`terminalFailures.delete(root)`).
    fn drop(&mut self) {
        failed().remove(&self.root);
    }
}

impl WatchObserver for Observer<'_> {
    fn batch(&self, line: Value) {
        self.inner.batch(line);
    }
    fn catchup_started(&self) {
        self.inner.catchup_started();
    }
    fn catchup_finished(&self, outcome: ScanOutcome, started_ms: u64, ended_ms: u64) {
        self.inner.catchup_finished(outcome, started_ms, ended_ms);
    }
    fn catchup_settled(&self) {
        self.inner.catchup_settled();
    }
    fn watcher_error(&self) {
        self.inner.watcher_error();
    }
    fn publish(&self, recovery: WatcherRecoveryState, progress: Progress) {
        self.inner.publish(recovery, progress);
        if self.scanned.replace(false) {
            super::schedule(&self.root);
        }
    }
    fn store(&self, events: Vec<StoreEvent>) {
        let mut settled = false;
        {
            let mut all = failed();
            for event in &events {
                match event {
                    StoreEvent::TerminalFailure(path) => {
                        all.entry(self.root.clone()).or_default().insert(path.clone());
                    }
                    StoreEvent::PathSuccess(path) => {
                        if let Some(set) = all.get_mut(&self.root) {
                            set.remove(path);
                            if set.is_empty() {
                                all.remove(&self.root);
                            }
                        }
                    }
                    StoreEvent::BatchSettled { .. } => settled = true,
                    StoreEvent::Scanned { .. } => self.scanned.set(true),
                    _ => {}
                }
            }
        }
        self.inner.store(events);
        if settled {
            super::schedule(&self.root);
        }
    }
}
