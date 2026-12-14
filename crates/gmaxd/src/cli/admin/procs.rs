//! The process and watcher-store helpers the admin commands share:
//! `isProcessRunning`, `killProcess` (`lib/utils/process.ts`) and the
//! lookups of `lib/utils/watcher-store.ts` over `cache/watchers.lmdb`.

use crate::cli::home::global_root;
use crate::daemon::watcher_store::{WatcherInfo, WatcherStore};
use std::time::Duration;


/// `isProcessRunning(pid)` of `watcher-store.ts`: `process.kill(pid, 0)`
/// does not throw.
pub fn is_process_running(pid: f64) -> bool {
    pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64 && crate::sys::process::kill(pid as i32, 0).is_ok()
}

fn signal(pid: f64, sig: i32) -> bool {
    pid.fract() == 0.0 && pid > 0.0 && pid <= i32::MAX as f64 && crate::sys::process::kill(pid as i32, sig).is_ok()
}

/// `killProcess(pid)`: SIGTERM, 3 s for it to go, then SIGKILL and 1 s more.
pub fn kill_process(pid: f64) -> bool {
    if !signal(pid, crate::sys::process::SIGTERM) {
        return false;
    }
    for _ in 0..30 {
        if !is_process_running(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    signal(pid, crate::sys::process::SIGKILL);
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

/// `getWatcherForProject(root) ?? getWatcherCoveringPath(root)`: the live
/// entry for `root` (a stale one is removed), else a live entry whose root
/// holds it, as its root and pid.
pub fn watcher_covering_path(root: &str) -> Option<(String, f64)> {
    if let Some(w) = watcher_for_project(root) {
        return Some((root.to_string(), w.pid));
    }
    let resolved = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let all = store()?.list(true).ok()?;
    all.into_iter()
        .find(|w| resolved.starts_with(&if w.key.ends_with('/') { w.key.clone() } else { format!("{}/", w.key) }) && w.alive())
        .map(|w| (w.key.clone(), w.pid().unwrap_or(0.0)))
}
