//! A watched project's health as `WatcherManager.health(root)` reports it,
//! shared between the project's watcher thread (which writes it through
//! [`WatchObserver`]) and the daemon (which reads it for `status` and a
//! search's `indexState`).
//!
//! As in Node, an unwatch clears the recovery evidence and the queue but
//! keeps `overflowCount`, `lastReconciledAt` and `catchupMs`; `catchupMs` is
//! set by every scan that finishes, complete or not, and never by an aborted
//! one, and `lastReconciledAt` only by a complete one. `catchupRunning`
//! holds from a run's first scan until the run settles, through the delay
//! before an incomplete scan's retry, as `catchups.has(root)` does.
//! `degraded` is `degradedRoots`: set by an incomplete scan, cleared by a
//! complete one or an unwatch, unchanged by an aborted one.

use crate::walk::watch::cli::WatchObserver;
use crate::walk::watch::queue::Progress;
use crate::walk::watch::recovery::{ScanOutcome, WatcherRecoveryState};
use serde_json::{Map, Value, json};
use std::sync::Mutex;

#[derive(Debug, Clone, Default)]
pub struct HealthState {
    /// `catchups.has(root)`: a catch-up run is in progress.
    pub catchup_running: bool,
    /// `degradedRoots.has(root)`: the last finished scan was incomplete.
    pub degraded: bool,
    /// `reconciledAt`: when the last complete scan ended (ms).
    pub last_reconciled_at: Option<u64>,
    /// `catchupDurations`: the last finished scan's length (ms).
    pub catchup_ms: Option<u64>,
    /// `overflowCounts`: subscription errors since the daemon started.
    pub overflow_count: u64,
    /// `recoveryStates.get(root)?.snapshot()`.
    pub recovery: Option<WatcherRecoveryState>,
    /// `processor.progress` while a processor runs.
    pub progress: Option<Progress>,
    /// Catch-up runs that ended (`runCatchup` settled): complete, aborted,
    /// failed, or incomplete with no retry left.
    pub settled_catchups: u64,
}

pub struct ProjectHealth {
    root: String,
    state: Mutex<HealthState>,
}

impl ProjectHealth {
    pub fn new(root: &str) -> Self {
        ProjectHealth { root: root.to_string(), state: Mutex::new(HealthState::default()) }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn snapshot(&self) -> HealthState {
        self.lock().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HealthState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The catch-up is running: `watchProject` returns with it registered
    /// (`runCatchup` sets `catchups` before the watch resolves), so a
    /// status asked right after a watch never reads an idle, unscanned root.
    pub fn mark_catchup_running(&self) {
        self.lock().catchup_running = true;
    }

    /// `unwatchProject`'s cleanup of this root's health.
    pub fn unwatched(&self) {
        let mut s = self.lock();
        s.catchup_running = false;
        s.degraded = false;
        s.recovery = None;
        s.progress = None;
    }

    /// The fields of `health(root)` the watcher keeps, in Node's order,
    /// undefined ones left out, then `progress` as `processor.progress`
    /// gives it while the project is watched.
    pub fn to_json(&self) -> Value {
        let s = self.snapshot();
        let mut m = Map::new();
        m.insert("catchupRunning".into(), json!(s.catchup_running));
        if let Some(t) = s.last_reconciled_at {
            m.insert("lastReconciledAt".into(), json!(t));
        }
        m.insert("overflowCount".into(), json!(s.overflow_count));
        if let Some(ms) = s.catchup_ms {
            m.insert("catchupMs".into(), json!(ms));
        }
        if let Some(r) = &s.recovery {
            m.insert("watcherRecovery".into(), serde_json::to_value(r).unwrap_or(Value::Null));
        }
        if let Some(p) = &s.progress {
            m.insert("progress".into(), progress_json(p));
        }
        Value::Object(m)
    }
}

/// `processor.progress`, in Node's key order.
pub fn progress_json(p: &Progress) -> Value {
    let q = &p.queue;
    json!({
        "pendingFiles": p.pending_files,
        "processing": p.processing,
        "failedFiles": p.failed_files,
        "recentFiles": p.recent_files,
        "recentReindexed": p.recent_reindexed,
        "queue": {
            "live": q.live,
            "catchup": q.catchup,
            "cleanup": q.cleanup,
            "activeFiles": q.active_files,
            "oldestLiveEditAgeMs": q.oldest_live_edit_age_ms,
        },
    })
}

impl WatchObserver for ProjectHealth {
    /// The batch line with the project's root, since 1 daemon prints the
    /// batches of every watched project.
    fn batch(&self, mut line: Value) {
        if let Value::Object(m) = &mut line {
            m.insert("root".into(), json!(self.root));
        }
        use std::io::Write;
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn catchup_started(&self) {
        self.mark_catchup_running();
    }

    fn catchup_finished(&self, outcome: ScanOutcome, started_ms: u64, ended_ms: u64) {
        let mut s = self.lock();
        if outcome == ScanOutcome::Aborted {
            return;
        }
        s.catchup_ms = Some(ended_ms.saturating_sub(started_ms));
        s.degraded = outcome == ScanOutcome::Incomplete;
        if outcome == ScanOutcome::Complete {
            s.last_reconciled_at = Some(ended_ms);
        }
    }

    fn catchup_settled(&self) {
        let mut s = self.lock();
        s.catchup_running = false;
        s.settled_catchups += 1;
    }

    fn watcher_error(&self) {
        self.lock().overflow_count += 1;
    }

    fn publish(&self, recovery: WatcherRecoveryState, progress: Progress) {
        let mut s = self.lock();
        s.recovery = Some(recovery);
        s.progress = Some(progress);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timings_follow_the_scan_outcome_and_survive_an_unwatch() {
        let h = ProjectHealth::new("/r");
        assert_eq!(h.to_json(), json!({"catchupRunning": false, "overflowCount": 0}));
        h.catchup_started();
        assert!(h.snapshot().catchup_running);
        h.catchup_finished(ScanOutcome::Incomplete, 1_000, 1_250);
        let s = h.snapshot();
        assert_eq!((s.catchup_running, s.catchup_ms, s.last_reconciled_at, s.degraded), (true, Some(250), None, true));
        h.catchup_finished(ScanOutcome::Aborted, 2_000, 9_000);
        h.catchup_settled();
        let s = h.snapshot();
        assert_eq!((s.catchup_running, s.catchup_ms, s.degraded), (false, Some(250), true));
        h.catchup_started();
        h.catchup_finished(ScanOutcome::Complete, 3_000, 3_100);
        assert!(!h.snapshot().degraded);
        h.catchup_finished(ScanOutcome::Incomplete, 3_200, 3_300);
        h.watcher_error();
        h.watcher_error();
        h.publish(crate::walk::watch::recovery::WatcherRecoveryTracker::default().snapshot(), Progress::default());
        let j = h.to_json();
        assert_eq!(j["lastReconciledAt"], json!(3_100));
        assert_eq!(j["catchupMs"], json!(100));
        assert!(h.snapshot().degraded);
        assert_eq!(j["overflowCount"], json!(2));
        assert_eq!(j["progress"]["queue"]["oldestLiveEditAgeMs"], Value::Null);
        assert!(j.get("watcherRecovery").is_some());
        h.unwatched();
        let j = h.to_json();
        assert!(j.get("watcherRecovery").is_none() && j.get("progress").is_none());
        assert!(!h.snapshot().degraded);
        assert_eq!(j["overflowCount"], json!(2));
        assert_eq!(j["lastReconciledAt"], json!(3_100));
    }
}
