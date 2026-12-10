//! `optimize`: `Daemon.runOptimize`, 1 version cleanup pass
//! (`performVersionCleanup` with no watcher grace) through
//! `crate::maint::cleanup`, answered as `{ ok, compaction, error? }`.
//!
//! Differs from Node: every watcher stops before the pass and starts again
//! after it, since each holds a shared store lease and cleanup takes the
//! exclusive one with a 750 ms timeout (Node pauses its watchers' writes and
//! keeps their subscriptions); a restarted watcher runs its catch-up walk.
//! No host pressure admission and no read window during the pass.

use super::{Ctx, ops};
use serde_json::{Value, json};
use std::path::Path;

/// `skippedCompaction(reason)`.
fn skipped(reason: &str) -> Value {
    json!({
        "status": "skipped",
        "reason": reason,
        "at": crate::maint::host::now_ms(),
        "attempts": 0,
        "elapsedMs": 0,
    })
}

/// The `optimize` answer.
pub async fn optimize(ctx: Ctx) -> Value {
    answer(version_cleanup(&ctx).await)
}

/// `{ ok: status === "completed", compaction, error: reason ?? status }`,
/// or the thrown error.
fn answer(outcome: anyhow::Result<Value>) -> Value {
    match outcome {
        Ok(compaction) => {
            let completed = compaction["status"] == "completed";
            let mut out = json!({"ok": completed, "compaction": compaction});
            if !completed {
                let reason = compaction.get("reason").filter(|r| r.is_string()).unwrap_or(&compaction["status"]).clone();
                out["error"] = reason;
            }
            out
        }
        Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
    }
}

/// `performVersionCleanup(0)`.
async fn version_cleanup(ctx: &Ctx) -> anyhow::Result<Value> {
    if ctx.slot.get().is_none() {
        anyhow::bail!("daemon resources not ready");
    }
    if ops::paused_reason().is_some() {
        anyhow::bail!("daemon resources not ready for version cleanup");
    }
    const DEFERRED: &str = "project or full-text indexing is active; version cleanup deferred without closing reads";
    if ops::any_active(ops::MAINTENANCE_DEFERRING_OPERATIONS) {
        return Ok(skipped(DEFERRED));
    }
    crate::daemon::pressure::assert_heavy_operation_admission("version-cleanup").map_err(anyhow::Error::msg)?;
    let _op = ops::exclusive("version-cleanup").await;
    crate::daemon::pressure::assert_heavy_operation_admission("version-cleanup").map_err(anyhow::Error::msg)?;
    let store_dir = ctx.projects.store_dir().to_string();
    if !Path::new(&store_dir).join("chunks.lance").is_dir() {
        return Ok(skipped("no indexed table"));
    }
    let projects = ctx.projects.clone();
    let roots = tokio::task::spawn_blocking(move || {
        let roots = projects.watched_roots();
        for root in &roots {
            if let Err(e) = projects.unwatch(root) {
                eprintln!("[daemon] Failed to unwatch {root} for version cleanup: {e:#}");
            }
        }
        roots
    })
    .await?;
    let result = crate::maint::cleanup::run(Path::new(&store_dir), crate::maint::cleanup::MAX_CLEANUP_VERSIONS).await;
    let projects = ctx.projects.clone();
    tokio::task::spawn_blocking(move || {
        for root in &roots {
            if let Err(e) = projects.watch(root) {
                eprintln!("[daemon] Failed to re-watch {root} after version cleanup: {e:#}");
            }
        }
    })
    .await?;
    let mut compaction = result?;
    // Node's CompactionResult carries no helper receipt.
    if let Some(m) = compaction.as_object_mut() {
        m.shift_remove("prune");
    }
    eprintln!("[daemon] Version cleanup completed: {compaction}");
    Ok(compaction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_follows_the_compaction_status() {
        let done = answer(Ok(json!({"status": "completed", "reason": "r"})));
        assert_eq!(done, json!({"ok": true, "compaction": {"status": "completed", "reason": "r"}}));
        let deferred = answer(Ok(skipped("busy")));
        assert_eq!(deferred["ok"], false);
        assert_eq!(deferred["error"], "busy");
        assert_eq!(deferred["compaction"]["attempts"], 0);
        let no_reason = answer(Ok(json!({"status": "failed"})));
        assert_eq!(no_reason["error"], "failed");
        assert_eq!(answer(Err(anyhow::anyhow!("daemon resources not ready"))), json!({"ok": false, "error": "daemon resources not ready"}));
    }
}
