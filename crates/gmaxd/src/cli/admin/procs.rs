//! The process and watcher-store helpers the admin commands share:
//! `isProcessRunning`, `killProcess` (`lib/utils/process.ts`) and the
//! lookups of `lib/utils/watcher-store.ts` over `cache/watchers.lmdb`.

use crate::cli::home::global_root;
use crate::daemon::watcher_store::{WatcherInfo, WatcherStore};
use std::time::Duration;


/// `isProcessRunning(pid)` of `watcher-store.ts`: `process.kill(pid, 0)`
/// does not throw.
pub fn is_process_running(pid: f64) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64 && unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
}

fn signal(pid: f64, sig: i32) -> bool {
    // SAFETY: sends a signal to a pid the caller read from a gmax record.
    pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64 && unsafe { libc::kill(pid as libc::pid_t, sig) } == 0
}

/// `killProcess(pid)`: SIGTERM, 3 s for it to go, then SIGKILL and 1 s more.
pub fn kill_process(pid: f64) -> bool {
    if !signal(pid, libc::SIGTERM) {
        return false;
    }
    for _ in 0..30 {
        if !is_process_running(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    signal(pid, libc::SIGKILL);
    for _ in 0..10 {
        if !is_process_running(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !is_process_running(pid)
}

/// A live watcher entry's pid.
pub struct Watcher {
    pub pid: f64,
}

fn store() -> Option<WatcherStore> {
    WatcherStore::open(&global_root()).ok()
}

/// `getWatcherForProject(root)`: a stale entry is removed.
pub fn watcher_for_project(root: &str) -> Option<Watcher> {
    let store = store()?;
    let info = store.list(true).ok()?.into_iter().find(|i| i.key == root)?;
    if info.alive() {
        return Some(Watcher { pid: info.pid().unwrap_or(0.0) });
    }
    store.unregister_root(root);
    None
}

/// `listWatchers()`: the live entries (dead ones are removed).
pub fn list_watchers() -> Vec<WatcherInfo> {
    store().and_then(|s| s.list(false).ok()).unwrap_or_default()
}

/// `unregisterWatcher(pid)`: the first entry with that pid.
pub fn unregister_watcher(pid: f64) {
    let Some(store) = store() else { return };
    if let Some(info) = store.list(true).ok().and_then(|all| all.into_iter().find(|i| i.pid() == Some(pid))) {
        store.unregister_root(&info.key);
    }
}
