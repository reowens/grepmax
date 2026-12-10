//! `remove`: `Daemon.removeProject`. The project's watcher stops, its rows
//! and MetaCache entries go and its watch leases are released; the registry
//! entry stays, as Node leaves `projects.json` to the CLI.

use crate::daemon::commands::indexing::fts::write_gate;
use crate::daemon::commands::indexing::{Ctx, ops};
use crate::daemon::done;
use crate::lease::{Options, StoreLease};
use crate::walk::node_path::basename;
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::mpsc::UnboundedSender;

/// The `remove` stream: the project lock, a shared `remove-project`
/// operation, then the removal and its `done` line. A pause that begins
/// before the lock comes answers `Aborted`; once running, the removal ends
/// as Node's does, which never reads its signal.
pub async fn run(ctx: Ctx, root: String, tx: UnboundedSender<Value>) {
    let request = ops::request();
    let _lock = match request.project_lock(&root).await {
        Ok(lock) => lock,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    let _op = match request.admit("remove-project").await {
        Ok(op) => op,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    if ctx.slot.get().is_none() {
        let _ = tx.send(done(json!({"ok": false, "error": "daemon resources not ready"})));
        return;
    }
    let was_watching = ctx.projects.is_watched(&root);
    let (c, r) = (ctx.clone(), root.clone());
    let handle = tokio::runtime::Handle::current();
    let (unwatched, outcome) = match tokio::task::spawn_blocking(move || remove(&c, &r, &handle)).await {
        Ok(v) => v,
        Err(e) => (false, Err(anyhow!("{e}"))),
    };
    let answer = match outcome {
        Ok(()) => json!({"ok": true}),
        Err(err) => {
            let mut msg = format!("{err:#}");
            if unwatched && was_watching {
                let (projects, r) = (ctx.projects.clone(), root.clone());
                let rewatched = tokio::task::spawn_blocking(move || projects.watch_if_wanted(&r))
                    .await
                    .map_err(|e| anyhow!("{e}"))
                    .and_then(|r| r);
                if let Err(watch_err) = rewatched {
                    // `String(err)` of an Error is `Error: <message>`.
                    msg = format!(
                        "Project removal failed: Error: {msg}; watcher restoration failed: Error: {watch_err:#}"
                    );
                }
            }
            eprintln!("[daemon] removeProject failed for {}: {msg}", basename(&root));
            json!({"ok": false, "error": msg})
        }
    };
    let _ = tx.send(done(answer));
}

/// On a blocking thread: unwatch, then the rows under `root/` (inside the
/// write gate and a shared store lease), the MetaCache keys under it in 1
/// write, and the leases. Returns whether the unwatch ran.
fn remove(ctx: &Ctx, root: &str, handle: &tokio::runtime::Handle) -> (bool, Result<()>) {
    if let Err(e) = ctx.projects.unwatch(root) {
        return (false, Err(e));
    }
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    let outcome = (|| {
        let store = ctx.projects.store_dir().to_string();
        write_gate(Path::new(&store))?;
        let mut lease = StoreLease::acquire_shared(Options::new(&store).role("gmaxd remove"))?;
        let deleted = handle.block_on(async { WriteTable::connect(&store).await?.delete_paths_with_prefix(&prefix).await });
        let released = lease.release();
        deleted?;
        released?;
        ctx.slot.after_commit(handle);
        let meta = ctx.projects.meta()?;
        let keys = meta.keys_with_prefix(&prefix)?;
        meta.write(&[], &keys)?;
        ctx.projects.release_watch(root, None)
    })();
    (true, outcome)
}
