//! `add` and `ensure-project`: `Daemon.addProject`, `ensureProject` and
//! `addProjectLocked`. A full sync of 1 project under its project lock and a
//! shared operation, with progress at most every 100 ms; a clean sync stamps
//! the registry entry and the project is watched if something wants it.

use super::startup::active_config;
use crate::daemon::commands::indexing::index::{OnProgress, Reindex, Synced, reindex_one, stop_on_close};
use crate::daemon::commands::indexing::{Ctx, ops};
use crate::daemon::{done, progress};
use crate::generation::project::ProjectGeneration;
use crate::generation::registry::{
    FullSyncStamp, RawEntry, RegistryConflict, WORKTREE_REFUSAL, get_project, get_project_raw, is_git_worktree_root,
    register_project, stamp_project_full_sync,
};
use crate::index::sync::SyncAborted;
use crate::walk::node_path::basename;
use anyhow::{Result, anyhow};
use serde_json::{Map, Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Add,
    Ensure,
}

impl Kind {
    fn operation(self) -> &'static str {
        match self {
            Kind::Add => "add-project",
            Kind::Ensure => "ensure-project",
        }
    }
}

fn failed(error: impl Into<String>) -> Value {
    json!({"ok": false, "error": error.into()})
}

/// `activeConfigurationError()`: the config file read now against the one
/// the daemon started with and the generation it runs.
pub fn configuration_error(ctx: &Ctx) -> Option<String> {
    let Some(active) = active_config() else { return Some("daemon resources not ready".into()) };
    let current = crate::walk::config::read_global_config(&ctx.home);
    let generation = match crate::generation::resolve_generation(&current) {
        Ok(g) => g,
        Err(e) => return Some(e.to_string()),
    };
    if generation.fingerprint != ctx.generation.fingerprint
        || current.get("embedMode") != active.get("embedMode")
        || current.get("mlxModel") != active.get("mlxModel")
    {
        return Some("daemon configuration is stale; restart the gmax daemon".into());
    }
    None
}

/// An object in the given key order, leaving out the keys with no value, as
/// `JSON.stringify` drops `undefined`.
fn entry(fields: &[(&str, Option<Value>)]) -> RawEntry {
    let mut m = Map::new();
    for (k, v) in fields {
        if let Some(v) = v {
            m.insert((*k).to_string(), v.clone());
        }
    }
    m
}

fn active(key: &str) -> Option<Value> {
    active_config().and_then(|c| c.get(key)).cloned()
}

/// The `add` and `ensure-project` streams. A pause that begins before the
/// lock comes answers `Aborted`, as `KeyedMutex` does.
pub async fn run(ctx: Ctx, root: String, kind: Kind, tx: UnboundedSender<Value>) {
    let request = ops::request();
    let stop = request.stop().clone();
    stop_on_close(tx.downgrade(), stop.clone());
    let _lock = match request.project_lock(&root).await {
        Ok(lock) => lock,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    let _op = match request.admit(kind.operation()).await {
        Ok(op) => op,
        Err(refusal) => {
            let _ = tx.send(done(refusal.response()));
            return;
        }
    };
    if stop.load(Ordering::SeqCst) {
        return;
    }
    if crate::walk::private::blocked(&root) {
        let _ = tx.send(done(failed(crate::walk::private::REFUSAL)));
        return;
    }
    // Only the explicit index operation may activate a registration-only root.
    if matches!(get_project(&ctx.home, &root), Ok(Some(p)) if p.status.as_deref() == Some("registered")) {
        let _ = tx.send(done(failed("Registered without indexing. Run gmax index to start indexing.")));
        return;
    }
    let answer = match kind {
        Kind::Add => add(&ctx, &root, &stop, &tx).await,
        Kind::Ensure => ensure(&ctx, &root, &stop, &tx).await,
    };
    let _ = tx.send(done(answer.unwrap_or_else(|e| failed(format!("{e:#}")))));
}

async fn add(ctx: &Ctx, root: &str, stop: &Arc<AtomicBool>, tx: &UnboundedSender<Value>) -> Result<Value> {
    if let Some(error) = configuration_error(ctx) {
        return Ok(failed(error));
    }
    let previous = get_project_raw(&ctx.home, root)?;
    add_locked(ctx, root, previous, stop, tx).await
}

async fn ensure(ctx: &Ctx, root: &str, stop: &Arc<AtomicBool>, tx: &UnboundedSender<Value>) -> Result<Value> {
    if let Some(error) = configuration_error(ctx) {
        return Ok(failed(error));
    }
    let project = get_project_raw(&ctx.home, root)?;
    if project.is_none() && is_git_worktree_root(root) {
        return Ok(failed(WORKTREE_REFUSAL));
    }
    let field = |k: &str| project.as_ref().and_then(|p| p.get(k)).cloned();
    if field("status").as_ref().and_then(Value::as_str) == Some("indexed") {
        ProjectGeneration::embedder(ctx.home.clone()).refuse_stale_watch(root)?;
        let (projects, r) = (ctx.projects.clone(), root.to_string());
        tokio::task::spawn_blocking(move || projects.watch_if_wanted(&r)).await??;
        return Ok(json!({"ok": true, "status": "indexed", "watched": true}));
    }
    register_project(
        &ctx.home,
        &entry(&[
            ("root", Some(json!(root))),
            ("name", Some(field("name").unwrap_or_else(|| json!(basename(root))))),
            ("vectorDim", active("vectorDim")),
            ("modelTier", active("modelTier")),
            ("embedMode", active("embedMode")),
            ("lastIndexed", Some(field("lastIndexed").unwrap_or_else(|| json!("")))),
            ("chunkCount", field("chunkCount")),
            ("status", Some(json!("pending"))),
            ("chunkerVersion", field("chunkerVersion")),
        ]),
    )?;
    add_locked(ctx, root, project, stop, tx).await
}

/// Progress at most every 100 ms, `filePath` always written.
fn progress_sender(tx: &UnboundedSender<Value>) -> OnProgress {
    let last: Mutex<Option<Instant>> = Mutex::new(None);
    let tx = tx.clone();
    Box::new(move |info| {
        crate::daemon::control::idle::touch();
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
        let _ = tx.send(progress(json!({
            "processed": info.processed,
            "indexed": info.indexed,
            "total": info.total,
            "filePath": info.file_path,
        })));
    })
}

async fn watch_if_wanted(ctx: &Ctx, root: &str) -> Result<()> {
    let (projects, r) = (ctx.projects.clone(), root.to_string());
    tokio::task::spawn_blocking(move || projects.watch_if_wanted(&r)).await?
}

/// `addProjectLocked`.
async fn add_locked(
    ctx: &Ctx,
    root: &str,
    previous: Option<RawEntry>,
    stop: &Arc<AtomicBool>,
    tx: &UnboundedSender<Value>,
) -> Result<Value> {
    if ctx.slot.get().is_none() || active_config().is_none() {
        return Ok(failed("daemon resources not ready"));
    }
    if get_project(&ctx.home, root)?.is_none() {
        if is_git_worktree_root(root) {
            return Ok(failed(WORKTREE_REFUSAL));
        }
        register_project(
            &ctx.home,
            &entry(&[
                ("root", Some(json!(root))),
                ("name", Some(json!(basename(root)))),
                ("vectorDim", active("vectorDim")),
                ("modelTier", active("modelTier")),
                ("embedMode", active("embedMode")),
                ("lastIndexed", Some(json!(""))),
                ("status", Some(json!("pending"))),
            ]),
        )?;
    }
    let was_watching = ctx.projects.is_watched(root);
    let mut quiesced = was_watching;
    let outcome = sync_and_stamp(ctx, root, &previous, stop, tx, &mut quiesced).await;
    let answer = match outcome {
        Ok(v) => Ok(v),
        Err(e) if stop.load(Ordering::SeqCst) || e.downcast_ref::<SyncAborted>().is_some() => {
            if let Some(p) = &previous {
                register_project(&ctx.home, p)?;
            }
            Ok(failed("aborted"))
        }
        Err(e) => {
            let msg = format!("{e:#}");
            eprintln!("[daemon] addProject failed for {}: {msg}", basename(root));
            if e.downcast_ref::<RegistryConflict>().is_none()
                && let Some(mut project) = get_project_raw(&ctx.home, root)?
            {
                project.insert("status".into(), json!("error"));
                register_project(&ctx.home, &project)?;
            }
            Ok(failed(msg))
        }
    };
    // The `finally` block: the restore is admitted as a heavy `watch`.
    if quiesced && !crate::daemon::pressure::stopping() {
        let restored = match crate::daemon::pressure::assert_heavy_operation_admission("watch") {
            Ok(()) => watch_if_wanted(ctx, root).await,
            Err(refusal) => Err(anyhow!(refusal)),
        };
        if let Err(e) = restored {
            eprintln!("[daemon] Could not restore watcher after add: {e:#}");
        }
    }
    crate::write::index_check::resume(ctx.projects.store_dir());
    answer
}

/// The `try` block of `addProjectLocked`: the sync, the stamp (or the
/// previous entry back after a degraded sync), the watcher, the answer.
async fn sync_and_stamp(
    ctx: &Ctx,
    root: &str,
    previous: &Option<RawEntry>,
    stop: &Arc<AtomicBool>,
    tx: &UnboundedSender<Value>,
    quiesced: &mut bool,
) -> Result<Value> {
    let job = Reindex {
        root: root.to_string(),
        reset: false,
        dry_run: false,
        rewatch: false,
        shared_lease: true,
        stop: stop.clone(),
        on_progress: progress_sender(tx),
    };
    let (projects, slot, handle) = (ctx.projects.clone(), ctx.slot.clone(), tokio::runtime::Handle::current());
    let synced: Synced = tokio::task::spawn_blocking(move || {
        let synced = reindex_one(&projects, job);
        slot.after_commit(&handle);
        synced
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;
    if stop.load(Ordering::SeqCst) {
        return Err(SyncAborted.into());
    }
    let r = &synced.result;
    if r.degraded {
        if let Some(p) = previous {
            register_project(&ctx.home, p)?;
        }
        crate::daemon::pending::schedule_retry(ctx, root);
    } else {
        crate::daemon::pending::clear_retry(root);
        let name = get_project(&ctx.home, root)?.map_or_else(|| basename(root).to_string(), |p| p.name);
        let embed_mode = active("embedMode").and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        stamp_project_full_sync(
            &ctx.home,
            &FullSyncStamp {
                root: root.to_string(),
                name: Some(name),
                generation: ctx.generation.clone(),
                embed_mode,
                chunk_count: synced.chunk_count.unwrap_or(0.0),
                chunker_version: crate::generation::CHUNKER_VERSION as f64,
                indexed_at: None,
                expected_fingerprint: Some(synced.expectation.embedding_fingerprint.clone()),
                expected_rebuild_id: Some(synced.expectation.rebuild_id.clone()),
            },
        )?;
    }
    watch_if_wanted(ctx, root).await?;
    *quiesced = false;
    Ok(json!({
        "ok": true,
        "processed": r.processed,
        "indexed": r.indexed,
        "total": r.processed,
        "failedFiles": r.failed_files,
        "degraded": r.degraded,
        "scanErrors": r.scan_errors,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_keeps_its_key_order_and_drops_absent_fields() {
        let e = entry(&[
            ("root", Some(json!("/r"))),
            ("name", Some(json!("r"))),
            ("vectorDim", None),
            ("status", Some(json!("pending"))),
            ("chunkerVersion", Some(json!(7))),
        ]);
        assert_eq!(serde_json::to_string(&e).unwrap(), r#"{"root":"/r","name":"r","status":"pending","chunkerVersion":7}"#);
    }
}
