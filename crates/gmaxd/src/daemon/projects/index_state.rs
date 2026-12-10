//! `Daemon.indexState(root)` and the agent form of `formatIndexStateFooter`
//! (`src/lib/output/index-state-footer.ts`), which a search answers with.
//!
//! Differs from Node: gmaxd has no full index in flight (`indexProgress`),
//! no polling fallback and no terminal-failure or coverage-gap tracking in
//! the health, so `degraded` is only an incomplete catch-up scan's
//! (`degradedRoots`) and `watcherMode` is `native`. An in-place embedding
//! migration's progress comes from `crate::daemon::migration`
//! ([`with_migration`]).

use super::health::{HealthState, progress_json};
use crate::walk::watch::queue::Progress;
use serde_json::{Map, Value, json};

/// The index state of 1 root: `health` is the root's shared health if it
/// was ever watched in this daemon, `watched` whether a watcher runs for it
/// now (Node's `processors.get(root)`), `status` its registry status.
pub fn index_state(health: Option<HealthState>, watched: bool, status: Option<&str>) -> Value {
    let health = health.unwrap_or_default();
    // A running processor always has progress; before its first publish
    // that is an idle queue.
    let progress: Option<Progress> = watched.then(|| health.progress.clone().unwrap_or_default());
    let batch_pending = progress.as_ref().map_or(0, |p| p.pending_files);
    let processing = progress.as_ref().is_some_and(|p| p.processing);
    let initial_pending = status == Some("pending");
    let pending_files = batch_pending;
    let (recent_files, recent_reindexed) = progress.as_ref().map_or((0, 0), |p| (p.recent_files, p.recent_reindexed));
    let verifying = !initial_pending && recent_files >= 50 && recent_reindexed == 0 && pending_files > 0;
    let mut m = Map::new();
    m.insert("indexing".into(), json!(processing || batch_pending > 0 || initial_pending));
    m.insert("pendingFiles".into(), json!(pending_files));
    m.insert("verifying".into(), json!(verifying));
    // `failedFiles` keeps its first place when the spread sets it again.
    m.insert("failedFiles".into(), json!(progress.as_ref().map_or(0, |p| p.failed_files)));
    m.insert("degraded".into(), json!(health.degraded));
    m.insert("watcherMode".into(), json!("native"));
    m.insert("catchupRunning".into(), json!(health.catchup_running));
    if let Some(t) = health.last_reconciled_at {
        m.insert("lastReconciledAt".into(), json!(t));
    }
    m.insert("overflowCount".into(), json!(health.overflow_count));
    if let Some(ms) = health.catchup_ms {
        m.insert("catchupMs".into(), json!(ms));
    }
    if let Some(r) = &health.recovery {
        m.insert("watcherRecovery".into(), serde_json::to_value(r).unwrap_or(Value::Null));
    }
    if let Some(p) = &progress {
        m.insert("queue".into(), progress_json(p)["queue"].clone());
    }
    Value::Object(m)
}

/// `indexState`'s migration part: a migrating root answers a mix of old
/// and new rows, flagged partial like the initial index. Its last counted
/// progress sits after `pendingFiles`, whenever there is one (paused too);
/// while files are left the root is indexing and `pendingFiles` is at least
/// the files left. Applied before [`paused`].
pub fn with_migration(state: &mut Value, migration: Option<crate::daemon::migration::Progress>) {
    let (Some(p), Value::Object(m)) = (migration, state) else { return };
    if p.files_left > 0 {
        let pending = m.get("pendingFiles").and_then(Value::as_u64).unwrap_or(0);
        m.insert("pendingFiles".into(), json!(pending.max(p.files_left as u64)));
        m.insert("indexing".into(), json!(true));
    }
    let mut out = Map::new();
    for (k, v) in std::mem::take(m) {
        let after = k == "pendingFiles";
        out.insert(k, v);
        if after {
            out.insert("migration".into(), p.to_json());
        }
    }
    *m = out;
}

/// A paused daemon's index state: nothing indexing, pending or verifying,
/// and no queue (`this.pausedReason == null && ...` in `indexState`).
pub fn paused(state: &mut Value) {
    if let Value::Object(m) = state {
        m.insert("indexing".into(), json!(false));
        m.insert("pendingFiles".into(), json!(0));
        m.insert("verifying".into(), json!(false));
        m.shift_remove("queue");
    }
}

/// `formatIndexStateFooter(state, { agent: true })`.
pub fn footer(state: &Value) -> Option<String> {
    let num = |k: &str| state.get(k).and_then(Value::as_f64).unwrap_or(0.0);
    let flag = |k: &str| state.get(k) == Some(&Value::Bool(true));
    let mode = state.get("watcherMode").and_then(Value::as_str);
    let failed = num("failedFiles");
    let mut issues: Vec<String> = Vec::new();
    if failed != 0.0 {
        issues.push(format!("{failed} files failed"));
    }
    if flag("degraded") && failed == 0.0 && mode != Some("degraded") {
        issues.push("reconciliation incomplete".into());
    }
    if mode == Some("polling") {
        issues.push("polling; changes may lag up to 5min".into());
    }
    if mode == Some("recovering") {
        issues.push("watcher recovering".into());
    }
    if mode == Some("degraded") {
        let reason = state.get("watcherReason").and_then(Value::as_str).unwrap_or("coverage incomplete");
        issues.push(format!("watcher degraded: {reason}"));
    }
    // A migration re-embeds through the catch-up scan, so its own line, with
    // files done and left, stands for the catch-up while files are left.
    let migration = state.get("migration");
    let mig = |k: &str| migration.and_then(|m| m.get(k)).and_then(Value::as_f64).unwrap_or(0.0);
    let migrating = mig("filesLeft") > 0.0;
    if flag("catchupRunning") && !migrating {
        issues.push("reconciling filesystem changes".into());
    }
    if !issues.is_empty() {
        let next = if failed != 0.0 || flag("degraded") {
            "inspect gmax watch status; retry after recovery"
        } else {
            "retry after reconciliation"
        };
        return Some(format!("[index: {} · results may be incomplete · {next}]", issues.join(" · ")));
    }
    if !flag("indexing") {
        return None;
    }
    let pending = num("pendingFiles");
    if flag("verifying") {
        return Some(format!("[index: verifying ~{pending} files · coverage not yet verified]"));
    }
    if migration.is_some() && migrating {
        let failed = mig("filesFailed");
        let failed = if failed != 0.0 { format!(" · {failed} failed") } else { String::new() };
        return Some(format!(
            "[index: migrating embeddings · {} files done · {} left{failed} · results may be incomplete — retry for full coverage]",
            mig("filesDone"),
            mig("filesLeft")
        ));
    }
    let mut parts = vec!["index: syncing".to_string()];
    if pending > 0.0 {
        parts.push(format!("~{pending} files pending"));
    }
    parts.push("results may be incomplete — retry for full coverage".into());
    Some(format!("[{}]", parts.join(" · ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unwatched_indexed_root_has_the_read_only_shape() {
        let s = index_state(None, false, Some("indexed"));
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"indexing":false,"pendingFiles":0,"verifying":false,"failedFiles":0,"degraded":false,"watcherMode":"native","catchupRunning":false,"overflowCount":0}"#
        );
        assert_eq!(footer(&s), None);
    }

    #[test]
    fn a_pending_root_is_indexing() {
        let s = index_state(None, false, Some("pending"));
        assert_eq!(s["indexing"], json!(true));
        assert_eq!(footer(&s).as_deref(), Some("[index: syncing · results may be incomplete — retry for full coverage]"));
    }

    #[test]
    fn a_watched_root_carries_its_health_and_queue_in_node_order() {
        let health = HealthState {
            catchup_running: false,
            degraded: false,
            last_reconciled_at: Some(5),
            catchup_ms: Some(7),
            overflow_count: 1,
            recovery: Some(crate::walk::watch::recovery::WatcherRecoveryTracker::default().snapshot()),
            progress: Some(Progress { pending_files: 3, failed_files: 2, ..Default::default() }),
            settled_catchups: 0,
        };
        let s = index_state(Some(health), true, Some("indexed"));
        let keys: Vec<&str> = s.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "indexing",
                "pendingFiles",
                "verifying",
                "failedFiles",
                "degraded",
                "watcherMode",
                "catchupRunning",
                "lastReconciledAt",
                "overflowCount",
                "catchupMs",
                "watcherRecovery",
                "queue"
            ]
        );
        assert_eq!((s["indexing"].clone(), s["pendingFiles"].clone(), s["failedFiles"].clone()), (json!(true), json!(3), json!(2)));
        assert_eq!(
            footer(&s).as_deref(),
            Some("[index: 2 files failed · results may be incomplete · inspect gmax watch status; retry after recovery]")
        );
    }

    #[test]
    fn a_watched_root_before_its_first_batch_has_an_idle_queue_and_an_unwatched_one_keeps_counters() {
        let s = index_state(None, true, Some("indexed"));
        assert_eq!(s["queue"]["live"], json!(0));
        let kept = HealthState { last_reconciled_at: Some(9), ..Default::default() };
        let s = index_state(Some(kept), false, Some("indexed"));
        assert_eq!(s["lastReconciledAt"], json!(9));
        assert!(s.get("queue").is_none());
        let running = HealthState { catchup_running: true, ..Default::default() };
        assert_eq!(
            footer(&index_state(Some(running), true, None)).as_deref(),
            Some("[index: reconciling filesystem changes · results may be incomplete · retry after reconciliation]")
        );
    }
}
