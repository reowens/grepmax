//! `repair-v2` protocol 1: `Daemon.repairRebuild`. The shared `chunks`
//! table is dropped and every registered project indexed again into a new
//! one at the configured width, streaming each phase.
//!
//! In order: admission; the exclusive `repair` operation, which stops every
//! watcher and refuses every shared operation busy until it ends; the exclusive store lease (phase `lease`); the projects reserved
//! under 1 rebuild id (phase `prepare`), the journal marked `dropping` and
//! the table dropped (a closed client aborts only before the drop); the
//! table made again and its width checked (phase `schema`); the served
//! store opened afresh; each project reindexed with reset and no rewatch
//! (phase `index`) and stamped with the rebuild id; the path and id
//! indexes checked; the journal completed when nothing failed; the lease
//! released, the exclusive operation ended and the watchers back.
//!
//! Differs from Node: gmaxd embeds only the small tier, so a configured
//! generation it does not run is refused before anything is touched (Node
//! changes its worker pool to the target); there is no worker pool or MLX
//! server to stop and start, no host pressure probe in the admission and no
//! maintenance loop to pause; the daemon holds no shared lease of its own,
//! so the exclusive lease is acquired and then released rather than
//! upgraded and downgraded; each restored watcher runs its catch-up walk on
//! its own thread, side by side, where Node's `catchupAll` runs them 1 root
//! at a time after every watcher is back; either way the `done` line waits
//! for them.

use super::index::{OnProgress, Reindex, embed_mode, reindex_one};
use super::{Ctx, ops};
use crate::daemon::{done, progress};
use crate::generation::registry::rebuild::{
    Reservation, complete_project_rebuild, mark_project_rebuild_dropping, reserve_projects_for_rebuild,
    restore_projects_after_rebuild,
};
use crate::generation::registry::{FullSyncStamp, RawEntry, get_project, stamp_project_full_sync};
use crate::generation::{CHUNKER_VERSION, Generation, embedder_generation, resolve_generation};
use crate::lease::{Options, StoreLease};
use crate::write::table::{TABLE_NAME, WriteTable, is_missing_table};
use anyhow::{Result, anyhow, bail};
use arrow_schema::DataType;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

/// The run's flags: the client gone (`clientAbort`), the exclusive
/// operation's stop flag, set by a pause, shutdown or a signal
/// (`operationSignal`), and the drop committed (`dropCommitted`), after
/// which a closed client no longer aborts.
#[derive(Clone, Default)]
struct Flags {
    client_gone: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicBool>,
}

impl Flags {
    fn dropped(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }

    /// `throwIfPreDropCancelled`: a stop throws its reason, the pause's
    /// `DaemonPausedError` or `OperationClosedError`.
    fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(ops::abort_reason().into());
        }
        if !self.dropped() && self.client_gone.load(Ordering::SeqCst) {
            bail!("client disconnected");
        }
        Ok(())
    }
}

/// Polls every 200 ms until the run drops its sender: a closed client
/// (Node's `close`) sets `client_gone` only before the drop, and SIGTERM or
/// SIGINT sets `stop`.
fn watch_flags(tx: WeakUnboundedSender<Value>, flags: Flags) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        loop {
            tick.tick().await;
            let Some(tx) = tx.upgrade() else { return };
            if crate::walk::watch::cli::SIGNALLED.load(Ordering::SeqCst) {
                flags.stop.store(true, Ordering::SeqCst);
            }
            if tx.is_closed() && !flags.dropped() {
                flags.client_gone.store(true, Ordering::SeqCst);
            }
        }
    });
}

/// `assertHeavyOperationAdmission(name)`.
fn admit(name: &str) -> Result<()> {
    crate::daemon::pressure::assert_heavy_operation_admission(name).map_err(anyhow::Error::msg)
}

/// `resolveEmbeddingGeneration(readGlobalConfig())`, refused when it is not
/// the generation gmaxd embeds.
fn target_generation(home: &Path) -> Result<Generation> {
    let target = resolve_generation(&crate::generation::config::read_global_config(home))?;
    let embedder = embedder_generation();
    if target.fingerprint != embedder.fingerprint {
        bail!(
            "repair refused: {} configures the {} tier ({}); gmaxd embeds only the {} tier ({})",
            home.join("config.json").display(),
            target.identity.tier,
            &target.fingerprint[..12],
            embedder.identity.tier,
            &embedder.fingerprint[..12]
        );
    }
    Ok(target)
}

/// `String(error)`: the error's name, then its message; a coordinator
/// refusal keeps its class's name.
fn js_error(e: &anyhow::Error) -> String {
    let name = match e.downcast_ref::<ops::Refusal>().and_then(|r| r.code) {
        Some("DAEMON_PAUSED") => "DaemonPausedError",
        Some("DAEMON_CLOSING") => "OperationClosedError",
        Some("DAEMON_BUSY") => "OperationBusyError",
        _ => "Error",
    };
    format!("{name}: {e:#}")
}

/// `GMAX_REPAIR_PREDROP_DELAY_MS`, a test hook: how long a rebuild waits
/// between its `prepare` line and the drop, where Node destroys its old
/// worker pool, so a check can land a pause before the drop. Unset, none.
fn predrop_delay() -> Option<Duration> {
    let ms = std::env::var("GMAX_REPAIR_PREDROP_DELAY_MS").ok()?.parse::<u64>().ok()?;
    (ms > 0).then(|| Duration::from_millis(ms))
}

fn str_field<'a>(e: &'a RawEntry, k: &str) -> Option<&'a str> {
    e.get(k).and_then(Value::as_str)
}

/// The `repair-v2` stream.
pub async fn repair_rebuild(ctx: Ctx, tx: UnboundedSender<Value>) {
    let flags = Flags::default();
    watch_flags(tx.downgrade(), flags.clone());
    let answer = run(&ctx, &tx, &flags).await;
    let _ = tx.send(done(answer));
}

/// What a failed run leaves: its error, whether the daemon must stop
/// (Node's `ready = false`), and the lease error's blockers.
struct Failed {
    error: anyhow::Error,
    shutdown: bool,
    /// The failure came after the reservation and the old store was put
    /// back, which republishes the resources even on a paused daemon.
    restored: bool,
}

impl From<anyhow::Error> for Failed {
    fn from(error: anyhow::Error) -> Self {
        Failed { error, shutdown: false, restored: false }
    }
}

async fn run(ctx: &Ctx, tx: &UnboundedSender<Value>, flags: &Flags) -> Value {
    // A paused daemon has no resources (`pauseWork` drops them).
    if ctx.slot.get().is_none() || ops::paused_reason().is_some() {
        return json!({"ok": false, "error": "daemon resources not ready"});
    }
    let target = match admit("repair").and_then(|()| target_generation(&ctx.home)) {
        Ok(g) => g,
        Err(e) => return json!({"ok": false, "error": format!("{e:#}")}),
    };
    // `runExclusive("repair", quiesce, fn)` with no options: from here to
    // its end every shared operation is refused busy. Watchers are restored
    // after it, as Node does.
    let mut desired: Vec<String> = Vec::new();
    let outcome = match ops::exclusive_with_stop("repair", false, None, &flags.stop) {
        Err(refusal) => Err(anyhow::Error::msg(refusal.message).into()),
        Ok(gate) => match admit("repair") {
            Ok(()) => {
                desired = quiesce_all(ctx).await;
                match gate.enter().await {
                    Err(refusal) => Err(anyhow::Error::msg(refusal.message).into()),
                    Ok(()) => match admit("repair") {
                        Ok(()) => rebuild(ctx, tx, flags, &target).await,
                        Err(e) => Err(e.into()),
                    },
                }
            }
            Err(e) => Err(e.into()),
        },
    };
    match outcome {
        Ok(mut result) => {
            for failure in restore_watchers(ctx, &desired, true).await {
                result.failures.push(failure);
            }
            result.answer()
        }
        Err(Failed { error, mut shutdown, restored }) => {
            let dropped = flags.dropped();
            let mut message = format!("{error:#}");
            // `this.ready && this.resources`: a pause drops the resources,
            // and only the recovery after the reservation puts them back.
            if !dropped && !shutdown && (restored || ops::paused_reason().is_none()) {
                let failed = restore_watchers(ctx, &desired, false).await;
                let watch_error = match failed.into_iter().next() {
                    Some(failure) => Some(format!("Error: {}", failure["error"].as_str().unwrap_or_default())),
                    // On a paused daemon the restored watchers come back, but
                    // `catchupAll`'s first `watch-catchup` is refused paused.
                    None => match ops::paused_reason() {
                        Some(reason) if !desired.is_empty() => {
                            Some(js_error(&anyhow::Error::new(ops::Refusal::paused(&reason))))
                        }
                        _ => None,
                    },
                };
                if let Some(watch_error) = watch_error {
                    shutdown = true;
                    message = format!("Pre-drop rebuild watcher restoration failed: {}; {watch_error}", js_error(&error));
                }
            }
            if dropped || shutdown {
                // `if (!this.ready) setImmediate(() => void this.shutdown())`.
                eprintln!("[daemon] repair left the daemon without a usable store; shutting down");
                crate::walk::watch::cli::SIGNALLED.store(true, Ordering::SeqCst);
            }
            let mut out = json!({"ok": false, "error": message, "degraded": dropped});
            if let Some(blockers) = crate::lease::describe(&error).get("blockers") {
                out["blockers"] = blockers.clone();
            }
            out
        }
    }
}

/// `quiesceAll`: every watcher stopped; returns the roots that were watched.
async fn quiesce_all(ctx: &Ctx) -> Vec<String> {
    let projects = ctx.projects.clone();
    tokio::task::spawn_blocking(move || {
        let roots = projects.watched_roots();
        for root in &roots {
            if let Err(e) = projects.unwatch(root) {
                eprintln!("[daemon] Failed to unwatch {root} for repair: {e:#}");
            }
        }
        roots
    })
    .await
    .unwrap_or_default()
}

/// After a run, each root that was watched is watched again. After a
/// finished rebuild only the `indexed` ones are, and a failure is reported
/// as `watch restore failed` (`watchProject`); after a failure before the
/// drop every one is (`resumeAll`), and the first failure ends it. Then the
/// restored watchers' catch-up runs are waited for (`catchupAll`), so the
/// `done` line follows them. Returns the failures.
async fn restore_watchers(ctx: &Ctx, roots: &[String], indexed_only: bool) -> Vec<Value> {
    let projects = ctx.projects.clone();
    let home = ctx.home.clone();
    let roots = roots.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut failures = Vec::new();
        let mut marks = Vec::new();
        for root in roots {
            if indexed_only
                && get_project(&home, &root).ok().flatten().and_then(|p| p.status).as_deref() != Some("indexed")
            {
                continue;
            }
            // A root something else watched meanwhile has its catch-up run
            // already under way or done.
            let mark = (!projects.is_watched(&root)).then(|| projects.settled_catchups(&root));
            match projects.watch(&root) {
                Ok(()) => marks.extend(mark.map(|m| (root, m))),
                Err(e) => {
                    let error = if indexed_only { format!("watch restore failed: {e:#}") } else { format!("{e:#}") };
                    failures.push(json!({"root": root, "error": error}));
                    if !indexed_only {
                        return failures;
                    }
                }
            }
        }
        projects.wait_catchups(&marks);
        failures
    })
    .await
    .unwrap_or_default()
}

struct Rebuilt {
    completed: usize,
    total: usize,
    failures: Vec<Value>,
    config_changed: bool,
    generation: String,
}

impl Rebuilt {
    fn answer(&self) -> Value {
        let mut out = json!({
            "ok": self.failures.is_empty(),
            "completed": self.completed,
            "total": self.total,
            "failures": self.failures,
            "configChanged": self.config_changed,
            "generation": self.generation,
        });
        if self.config_changed {
            out["warning"] = json!("configured embedding changed during rebuild; another rebuild is required");
        }
        out
    }
}

/// Acquires the exclusive store lease on a blocking thread; a closed client
/// or a stopping daemon aborts the wait.
async fn exclusive_lease(store_dir: &str, flags: &Flags) -> Result<StoreLease> {
    let abort = Arc::new(AtomicBool::new(false));
    let relay = {
        let (abort, flags) = (abort.clone(), flags.clone());
        tokio::spawn(async move {
            loop {
                if flags.check().is_err() {
                    abort.store(true, Ordering::SeqCst);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
    };
    let mut options = Options::new(store_dir).role("gmaxd repair");
    options.abort = Some(abort);
    let acquired = tokio::task::spawn_blocking(move || StoreLease::acquire_exclusive(options)).await;
    relay.abort();
    acquired.map_err(|e| anyhow!("{e}"))?
}

/// Releases the lease on a blocking thread.
async fn release(mut lease: StoreLease) -> Result<()> {
    tokio::task::spawn_blocking(move || lease.release()).await.map_err(|e| anyhow!("{e}"))?
}

/// The body of `runExclusive("repair")`, from the lease to the journal.
async fn rebuild(ctx: &Ctx, tx: &UnboundedSender<Value>, flags: &Flags, target: &Generation) -> Result<Rebuilt, Failed> {
    flags.check()?;
    let _ = tx.send(progress(json!({"phase": "lease", "message": "waiting for exclusive store ownership"})));
    let store_dir = ctx.projects.store_dir().to_string();
    std::fs::create_dir_all(&store_dir).map_err(anyhow::Error::from)?;
    let lease = exclusive_lease(&store_dir, flags).await.map_err(|e| resumed(&store_dir, e.into()))?;
    if let Err(e) = flags.check() {
        return Err(resumed(&store_dir, recover(release(lease).await.err(), None, e)));
    }
    let reservation = match reserve_projects_for_rebuild(&ctx.home, target) {
        Ok(r) => r,
        Err(e) => return Err(resumed(&store_dir, recover(release(lease).await.err(), None, e))),
    };
    let _ = tx.send(progress(json!({
        "phase": "prepare",
        "rebuildId": reservation.rebuild_id,
        "projects": reservation.reserved.len(),
    })));
    if let Some(delay) = predrop_delay() {
        eprintln!("[hook] predrop delay {}ms before the drop", delay.as_millis());
        tokio::time::sleep(delay).await;
    }
    let rebuilt = match drop_and_recreate(ctx, flags, &lease, &store_dir, &reservation).await {
        Ok(()) => index_all(ctx, tx, flags, target, &reservation).await,
        Err(e) => Err(e),
    };
    match rebuilt {
        Ok(mut result) => {
            ensure_row_indexes(&store_dir).await;
            let (slot, handle) = (ctx.slot.clone(), tokio::runtime::Handle::current());
            let _ = tokio::task::spawn_blocking(move || slot.after_commit(&handle)).await;
            release(lease).await.map_err(|e| Failed { error: e, shutdown: true, restored: false })?;
            let finish = (|| {
                let current = resolve_generation(&crate::generation::config::read_global_config(&ctx.home))?;
                result.config_changed = current.fingerprint != target.fingerprint;
                if result.failures.is_empty() {
                    complete_project_rebuild(&ctx.home, &reservation.rebuild_id)?;
                }
                Ok::<_, anyhow::Error>(())
            })();
            finish.map_err(|e| Failed { error: e, shutdown: true, restored: false })?;
            Ok(result)
        }
        Err(e) if flags.dropped() => {
            let _ = release(lease).await;
            Err(Failed { error: e, shutdown: true, restored: false })
        }
        Err(e) => Err(resumed(&store_dir, recover(release(lease).await.err(), Some((&ctx.home, &reservation)), e))),
    }
}

/// A failure before the drop that put the old store back resumes its
/// maintenance loop (`resumeMaintenanceLoop`), so its path and id indexes
/// are checked.
fn resumed(store_dir: &str, failed: Failed) -> Failed {
    if !failed.shutdown {
        crate::write::index_check::resume(store_dir);
    }
    failed
}

/// The failure before the drop: the reservation undone and the lease gone.
/// A recovery step that fails stops the daemon, as Node's
/// `Pre-drop rebuild recovery failed`.
fn recover(release_error: Option<anyhow::Error>, reserved: Option<(&Path, &Reservation)>, error: anyhow::Error) -> Failed {
    let mut recovery_error = release_error;
    if let Some((home, reservation)) = reserved
        && let Err(e) = restore_projects_after_rebuild(home, reservation)
    {
        recovery_error.get_or_insert(e);
    }
    match recovery_error {
        None => Failed { error, shutdown: false, restored: reserved.is_some() },
        Some(cause) => Failed {
            error: anyhow!("Pre-drop rebuild recovery failed: {}; {}", js_error(&error), js_error(&cause)),
            shutdown: true,
            restored: false,
        },
    }
}

/// `markProjectRebuildDropping`, then the drop under the exclusive lease.
async fn drop_and_recreate(
    ctx: &Ctx,
    flags: &Flags,
    lease: &StoreLease,
    store_dir: &str,
    reservation: &Reservation,
) -> Result<()> {
    flags.check()?;
    let db = WriteTable::connect(store_dir).await?;
    mark_project_rebuild_dropping(&ctx.home, reservation)?;
    let dir = Path::new(store_dir);
    let dropped = lease
        .with_exclusive_use(dir, async {
            match db.db.drop_table(TABLE_NAME, &[]).await {
                Ok(()) => Ok(()),
                Err(e) if is_missing_table(&e) => Ok(()),
                Err(e) => Err(anyhow::Error::from(e)),
            }
        })
        .await;
    match dropped {
        Ok(()) => flags.dropped.store(true, Ordering::SeqCst),
        Err(e) => {
            // LanceDB has no commit token: an absent table means the drop
            // happened, and a state that cannot be read counts as dropped.
            let absent = db.open_existing().await.map(|t| t.is_none()).unwrap_or(true);
            if absent {
                flags.dropped.store(true, Ordering::SeqCst);
            }
            return Err(e);
        }
    }
    eprintln!("[daemon] repair dropped the {TABLE_NAME} table");
    Ok(())
}

/// The new table's `path_idx`, then `id_idx`, as Node's new `VectorDB`
/// checks them once the rebuild's writes are done
/// (`schedulePathIndexCheck`): skipped unless disk pressure is ok and the
/// write gate open, and a failure is logged, not answered.
async fn ensure_row_indexes(store_dir: &str) {
    let dir = Path::new(store_dir);
    if super::fts::disk_pressure(dir) != "ok" || super::fts::write_gate(dir).is_err() {
        return;
    }
    let db = match WriteTable::connect(store_dir).await {
        Ok(db) => db,
        Err(e) => return eprintln!("[vectordb] Path index check deferred: {e:#}"),
    };
    for (column, name, label) in [("path", "path_idx", "Path"), ("id", "id_idx", "Id")] {
        match db.ensure_scalar_index(column, name).await {
            Ok(outcome @ ("built" | "refreshed")) => eprintln!("[vectordb] {name} {outcome}"),
            Ok(_) => {}
            Err(e) => eprintln!("[vectordb] {label} index check deferred: {e:#}"),
        }
    }
}

/// `getSchemaVectorDim()`: the width of the `vector` column.
fn vector_dim(schema: &arrow_schema::Schema) -> Option<i32> {
    match schema.field_with_name("vector").ok()?.data_type() {
        DataType::FixedSizeList(_, n) => Some(*n),
        _ => None,
    }
}

/// Phase `schema`, then phase `index` for each reserved project.
async fn index_all(
    ctx: &Ctx,
    tx: &UnboundedSender<Value>,
    flags: &Flags,
    target: &Generation,
    reservation: &Reservation,
) -> Result<Rebuilt> {
    let _ = tx.send(progress(json!({"phase": "schema", "message": "creating target table"})));
    let store_dir = ctx.projects.store_dir().to_string();
    let db = WriteTable::connect(&store_dir).await?;
    let table = db.ensure_table().await?;
    let physical = vector_dim(table.schema().await?.as_ref());
    if physical.map(f64::from) != Some(target.identity.vector_dim) {
        bail!(
            "rebuilt table dimension {} does not match target {}",
            physical.map_or("missing".to_string(), |d| d.to_string()),
            crate::generation::js_number_string(target.identity.vector_dim)
        );
    }
    drop((table, db));
    let (slot, handle) = (ctx.slot.clone(), tokio::runtime::Handle::current());
    tokio::task::spawn_blocking(move || slot.replace(&handle)).await.map_err(|e| anyhow!("{e}"))??;

    let total = reservation.reserved.len();
    let mut completed = 0usize;
    let mut failures = Vec::new();
    for project in &reservation.reserved {
        if flags.stop.load(Ordering::SeqCst) {
            return Err(ops::abort_reason().into());
        }
        let root = str_field(project, "root").unwrap_or_default().to_string();
        let name = str_field(project, "name").map(str::to_string);
        let mut line = Map::new();
        line.insert("phase".into(), json!("index"));
        line.insert("root".into(), json!(root));
        if let Some(n) = &name {
            line.insert("project".into(), json!(n));
        }
        let mut opening = line.clone();
        opening.insert("completed".into(), json!(completed));
        opening.insert("totalProjects".into(), json!(total));
        let _ = tx.send(progress(Value::Object(opening)));
        match index_one(ctx, tx, flags, target, reservation, &root, name, line).await {
            Ok(()) => completed += 1,
            Err(e) => failures.push(json!({"root": root, "error": format!("{e:#}")})),
        }
    }
    Ok(Rebuilt { completed, total, failures, config_changed: false, generation: target.fingerprint.clone() })
}

/// 1 project: `reindexOneProject` with reset and no rewatch, its progress
/// unthrottled, then the stamp with the rebuild id.
#[allow(clippy::too_many_arguments)]
async fn index_one(
    ctx: &Ctx,
    tx: &UnboundedSender<Value>,
    flags: &Flags,
    target: &Generation,
    reservation: &Reservation,
    root: &str,
    name: Option<String>,
    line: Map<String, Value>,
) -> Result<()> {
    let ptx = tx.clone();
    let on_progress: OnProgress = Box::new(move |info| {
        let mut l = line.clone();
        l.insert("processed".into(), json!(info.processed));
        l.insert("indexed".into(), json!(info.indexed));
        l.insert("total".into(), json!(info.total));
        l.insert("filePath".into(), json!(info.file_path));
        let _ = ptx.send(progress(Value::Object(l)));
    });
    let job = Reindex {
        root: root.to_string(),
        reset: true,
        dry_run: false,
        rewatch: false,
        shared_lease: false,
        stop: flags.stop.clone(),
        on_progress,
    };
    let projects = ctx.projects.clone();
    let slot = ctx.slot.clone();
    let handle = tokio::runtime::Handle::current();
    let synced = tokio::task::spawn_blocking(move || {
        let synced = reindex_one(&projects, job);
        slot.after_commit(&handle);
        synced
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;
    if synced.result.degraded {
        bail!("degraded scan ({} failed files)", synced.result.failed_files);
    }
    let chunk_count = synced.chunk_count.ok_or_else(|| anyhow!("no row count after the sync"))?;
    stamp_project_full_sync(
        &ctx.home,
        &FullSyncStamp {
            root: root.to_string(),
            name,
            generation: target.clone(),
            embed_mode: embed_mode(ctx),
            chunk_count,
            chunker_version: CHUNKER_VERSION as f64,
            indexed_at: None,
            expected_fingerprint: Some(Some(target.fingerprint.clone())),
            expected_rebuild_id: Some(Some(reservation.rebuild_id.clone())),
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_has_nodes_fields_and_order() {
        let mut r = Rebuilt { completed: 2, total: 2, failures: vec![], config_changed: false, generation: "g".into() };
        assert_eq!(
            serde_json::to_string(&done(r.answer())).unwrap(),
            r#"{"type":"done","ok":true,"completed":2,"total":2,"failures":[],"configChanged":false,"generation":"g"}"#
        );
        r.config_changed = true;
        r.failures.push(json!({"root": "/a", "error": "x"}));
        let a = r.answer();
        assert_eq!(a["ok"], false);
        assert_eq!(a["warning"], "configured embedding changed during rebuild; another rebuild is required");
    }

    #[test]
    fn a_closed_client_aborts_only_before_the_drop() {
        let f = Flags::default();
        assert!(f.check().is_ok());
        f.client_gone.store(true, Ordering::SeqCst);
        assert_eq!(f.check().unwrap_err().to_string(), "client disconnected");
        f.dropped.store(true, Ordering::SeqCst);
        assert!(f.check().is_ok());
        f.stop.store(true, Ordering::SeqCst);
        assert!(f.check().is_err());
    }

    #[test]
    fn a_coordinator_refusal_keeps_its_class_name() {
        let paused = anyhow::Error::new(ops::Refusal::paused("why"));
        assert_eq!(js_error(&paused), "DaemonPausedError: gmax is serving bounded reads; indexing and heavy work are paused: why");
        assert_eq!(format!("{paused:#}"), "gmax is serving bounded reads; indexing and heavy work are paused: why");
        assert_eq!(js_error(&anyhow::Error::new(ops::Refusal::closed())), "OperationClosedError: daemon is closing");
        assert_eq!(js_error(&anyhow!("lease lost")), "Error: lease lost");
    }

    #[test]
    fn the_vector_width_comes_from_the_schema() {
        assert_eq!(vector_dim(&crate::write::table::build_schema(384)), Some(384));
        assert_eq!(vector_dim(&arrow_schema::Schema::empty()), None);
    }

    #[test]
    fn the_target_must_be_the_generation_gmaxd_embeds() {
        let home = std::env::temp_dir().join(format!("gmaxd-repair-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(target_generation(&home).unwrap().fingerprint, embedder_generation().fingerprint);
        std::fs::write(home.join("config.json"), r#"{"modelTier":"standard"}"#).unwrap();
        let refused = target_generation(&home);
        let _ = std::fs::remove_dir_all(&home);
        assert!(refused.unwrap_err().to_string().starts_with("repair refused: "));
    }
}
