//! `src/lib/daemon/embedding-migration.ts`: the projects moving to a new
//! embedding generation in place.
//!
//! The re-embedding itself is the watcher's: while a project migrates, a
//! file whose MetaCache entry carries another generation mark is not cache
//! current, so the catch-up and the batch processor re-embed it behind live
//! edits (`CachedTarget`, `is_off_generation`). This module counts the
//! progress from the per-file marks, as `EmbeddingMigrations` does, so a
//! restart resumes with no saved state, and stamps the registry with the new
//! identity when no file is left on the old generation and the project is
//! idle.
//!
//! gmaxd embeds only the small tier. The migration's target is the
//! configured generation (Node's `activeGeneration`); when that is not the
//! generation gmaxd embeds, nothing is counted or stamped, and each project
//! that would migrate is refused once in the log.

use crate::generation::config::read_global_config;
use crate::generation::registry::{
    FullSyncStamp, ProjectEntry, RegistryConflict, load_raw, load_registry, stamp_project_full_sync,
};
use crate::generation::{CHUNKER_VERSION, Generation, embedder_generation, migration_target, resolve_generation};
use crate::meta::GenerationCount;
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub mod observer;

/// `REFRESH_INTERVAL_MS`.
pub const REFRESH_INTERVAL_MS: u64 = 2_000;

/// `EmbeddingMigrationProgress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub files_done: usize,
    pub files_left: usize,
    /// Old-generation files whose retries ran out; they do not hold the finish.
    pub files_failed: usize,
}

impl Progress {
    /// The object Node answers, in its key order.
    pub fn to_json(&self) -> Value {
        json!({"filesDone": self.files_done, "filesLeft": self.files_left, "filesFailed": self.files_failed})
    }
}

/// `countGeneration(prefix, mark, failed)` on the daemon's MetaCache, or
/// `None` while it has none (a paused daemon closed it).
pub type CountFn = dyn Fn(&str, &str, &HashSet<String>) -> Option<Result<GenerationCount>> + Send + Sync;

/// The tracker's `Deps`.
pub struct Deps {
    /// `PATHS.globalRoot`, whose `projects.json` is read and stamped.
    pub home: PathBuf,
    /// The configured generation, resolved once at start.
    pub configured: Option<Generation>,
    /// The generation the embedder runs.
    pub embedder: Generation,
    pub count: Box<CountFn>,
    /// No queued, active or catch-up work for the root.
    pub idle: Box<dyn Fn(&str) -> bool + Send + Sync>,
    /// Files of the root whose automatic retries ran out in this daemon run.
    pub failed: Box<dyn Fn(&str) -> HashSet<String> + Send + Sync>,
    pub log: Box<dyn Fn(String) + Send + Sync>,
}

#[derive(Default)]
struct State {
    progress: HashMap<String, (Progress, u64)>,
    running: HashSet<String>,
    again: HashSet<String>,
    timers: HashSet<String>,
    refused: HashSet<String>,
    closed: bool,
}

pub struct Migrations {
    deps: Deps,
    state: Mutex<State>,
}

fn now_ms() -> u64 {
    crate::walk::watch::recovery::now_ms()
}

impl Migrations {
    pub fn new(deps: Deps) -> Arc<Self> {
        Arc::new(Migrations { deps, state: Mutex::new(State::default()) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The generation migrations move to: the configured one, when gmaxd
    /// embeds it.
    fn generation(&self) -> Option<&Generation> {
        self.deps.configured.as_ref().filter(|g| g.fingerprint == self.deps.embedder.fingerprint)
    }

    /// `getProject(root)`; a registry that cannot be read has none.
    fn project(&self, root: &str) -> Option<ProjectEntry> {
        load_registry(&self.deps.home).ok()?.into_iter().find(|e| e.root == root)
    }

    /// `migrationTarget(project, generation())`. A project that would
    /// migrate to a configured generation gmaxd does not embed is refused,
    /// once per root, before anything is counted or written.
    fn target(&self, project: Option<&ProjectEntry>) -> Option<String> {
        if let Some(g) = self.generation() {
            return migration_target(project, Some(g));
        }
        let (project, configured) = (project?, self.deps.configured.as_ref()?);
        if migration_target(Some(project), Some(configured)).is_some() && self.lock().refused.insert(project.root.clone()) {
            (self.deps.log)(format!(
                "embedding migration refused for {}: {} configures the {} tier ({}); gmaxd embeds only the {} tier ({}); nothing was re-embedded or stamped",
                project.root,
                self.deps.home.join("config.json").display(),
                configured.identity.tier,
                &configured.fingerprint[..12],
                self.deps.embedder.identity.tier,
                &self.deps.embedder.fingerprint[..12],
            ));
        }
        None
    }

    /// `snapshot(root)`: the last counted progress for a migrating root;
    /// schedules a recount when there is none or it is 2 s old.
    pub fn snapshot(self: &Arc<Self>, root: &str) -> Option<Progress> {
        let project = self.project(root);
        if self.target(project.as_ref()).is_none() {
            self.lock().progress.remove(root);
            return None;
        }
        let known = self.lock().progress.get(root).copied();
        if known.is_none_or(|(_, at)| now_ms().saturating_sub(at) >= REFRESH_INTERVAL_MS) {
            self.schedule(root);
        }
        known.map(|(p, _)| p)
    }

    /// `schedule(root)`: recount soon, batched to 1 count per interval, then
    /// maybe finish.
    pub fn schedule(self: &Arc<Self>, root: &str) {
        let wait = {
            let mut s = self.lock();
            if s.closed || !s.timers.insert(root.to_string()) {
                return;
            }
            s.progress.get(root).map_or(0, |(_, at)| REFRESH_INTERVAL_MS.saturating_sub(now_ms().saturating_sub(*at)))
        };
        let me = self.clone();
        let root = root.to_string();
        let spawned = std::thread::Builder::new().name("gmaxd-migration".into()).spawn({
            let root = root.clone();
            move || {
                if wait > 0 {
                    std::thread::sleep(Duration::from_millis(wait));
                }
                {
                    let mut s = me.lock();
                    s.timers.remove(&root);
                    if s.closed {
                        return;
                    }
                }
                if let Err(e) = me.refresh(&root) {
                    (me.deps.log)(format!("migration count failed for {root}: {e:#}"));
                }
            }
        });
        if spawned.is_err() {
            self.lock().timers.remove(&root);
        }
    }

    /// `refresh(root)`: count now, or once more after the count running.
    pub fn refresh(self: &Arc<Self>, root: &str) -> Result<Option<Progress>> {
        {
            let mut s = self.lock();
            if s.running.contains(root) {
                s.again.insert(root.to_string());
                return Ok(s.progress.get(root).map(|(p, _)| *p));
            }
            s.running.insert(root.to_string());
        }
        let counted = self.count(root);
        let again = {
            let mut s = self.lock();
            s.running.remove(root);
            s.again.remove(root)
        };
        if again {
            self.schedule(root);
        }
        counted?;
        Ok(self.lock().progress.get(root).map(|(p, _)| *p))
    }

    /// `close()`: no timer fires after it.
    pub fn close(&self) {
        let mut s = self.lock();
        s.closed = true;
        s.timers.clear();
    }

    fn count(&self, root: &str) -> Result<()> {
        let project = self.project(root);
        let (Some(generation), Some(target), Some(project)) =
            (self.generation().cloned(), self.target(project.as_ref()), project)
        else {
            self.lock().progress.remove(root);
            return Ok(());
        };
        let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
        let failed = (self.deps.failed)(root);
        let Some(counted) = (self.deps.count)(&prefix, &target, &failed) else {
            self.lock().progress.remove(root);
            return Ok(());
        };
        let c = counted?;
        let progress = Progress { files_done: c.done, files_left: c.left, files_failed: c.failed };
        self.lock().progress.insert(root.to_string(), (progress, now_ms()));
        if c.left > 0 || !(self.deps.idle)(root) {
            return Ok(());
        }
        let raw = load_raw(&self.deps.home)?.into_iter().find(|e| e.get("root").and_then(Value::as_str) == Some(root));
        let field = |k: &str| raw.as_ref().and_then(|e| e.get(k)).cloned();
        let stamp = FullSyncStamp {
            root: root.to_string(),
            name: Some(project.name.clone()),
            generation,
            embed_mode: if field("embedMode").as_ref().and_then(Value::as_str) == Some("cpu") { "cpu" } else { "gpu" }
                .to_string(),
            chunk_count: field("chunkCount").as_ref().and_then(Value::as_f64).unwrap_or(0.0),
            chunker_version: CHUNKER_VERSION as f64,
            indexed_at: field("lastIndexed").as_ref().and_then(Value::as_str).map(str::to_string),
            expected_fingerprint: Some(project.embedding_fingerprint.clone()),
            expected_rebuild_id: None,
        };
        match stamp_project_full_sync(&self.deps.home, &stamp) {
            Ok(_) => {
                self.lock().progress.remove(root);
                let failed = if c.failed > 0 {
                    format!(", {} failed and keep their old rows until they index", c.failed)
                } else {
                    String::new()
                };
                (self.deps.log)(format!(
                    "embedding migration finished for {root}: {} files on the new generation{failed}",
                    c.done
                ));
                Ok(())
            }
            Err(e) => match e.downcast_ref::<RegistryConflict>() {
                Some(conflict) => {
                    (self.deps.log)(format!("migration finish deferred for {root}: {}", conflict.0));
                    Ok(())
                }
                None => Err(e),
            },
        }
    }

    /// `embeddingMigrationStatus()`: each registered project migrating in
    /// place, with its last counted progress (null before the first count).
    /// A registry that cannot be read lists none.
    pub fn status(self: &Arc<Self>) -> Vec<Value> {
        let Ok(projects) = load_registry(&self.deps.home) else { return Vec::new() };
        projects
            .iter()
            .filter_map(|p| {
                let progress = self.snapshot(&p.root);
                self.target(Some(p))?;
                let n = |f: fn(&Progress) -> usize| progress.as_ref().map_or(Value::Null, |p| json!(f(p)));
                Some(json!({
                    "root": p.root,
                    "filesDone": n(|p| p.files_done),
                    "filesLeft": n(|p| p.files_left),
                    "filesFailed": n(|p| p.files_failed),
                }))
            })
            .collect()
    }
}

/// The configured generation of `home` (`resolveEmbeddingGeneration(
/// readGlobalConfig())`), `None` when it does not resolve.
pub fn configured(home: &Path) -> Option<Generation> {
    resolve_generation(&read_global_config(home)).ok()
}

static TRACKER: OnceLock<Arc<Migrations>> = OnceLock::new();

/// The daemon's tracker, made at start.
pub fn install(m: Arc<Migrations>) {
    let _ = TRACKER.set(m);
}

/// The daemon's tracker, wired to its MetaCache, its watchers' health and
/// their terminal failures. While the daemon is paused it has no MetaCache,
/// as Node's pause closes it, so nothing is counted.
pub fn for_daemon(projects: Arc<crate::daemon::projects::Projects>) -> Arc<Migrations> {
    let home = projects.home().to_path_buf();
    let (meta, health) = (projects.clone(), projects);
    Migrations::new(Deps {
        configured: configured(&home),
        home,
        embedder: embedder_generation(),
        count: Box::new(move |prefix, mark, failed| {
            if crate::daemon::commands::indexing::ops::paused_reason().is_some() {
                return None;
            }
            let m = meta.meta().ok()?;
            Some(m.count_generation(prefix, mark, failed))
        }),
        idle: Box::new(move |root| {
            health.health_handle(root).is_none_or(|h| {
                let s = h.snapshot();
                let (processing, pending) = s.progress.as_ref().map_or((false, 0), |p| (p.processing, p.pending_files));
                !processing && pending == 0 && !s.catchup_running
            })
        }),
        failed: Box::new(observer::failed_paths),
        log: Box::new(|m| eprintln!("[daemon] {m}")),
    })
}

/// `embeddingMigrations.snapshot(root)`, if the daemon tracks migrations.
pub fn snapshot(root: &str) -> Option<Progress> {
    TRACKER.get()?.snapshot(root)
}

/// `embeddingMigrations.schedule(root)`, the watcher's `onWorkSettled`.
pub fn schedule(root: &str) {
    if let Some(t) = TRACKER.get() {
        t.schedule(root);
    }
}

/// `embeddingMigrationStatus()` for `ping`; without a tracker, the
/// migrating projects with no counts.
pub fn status(home: &Path) -> Vec<Value> {
    match TRACKER.get() {
        Some(t) => t.status(),
        None => untracked_status(home, configured(home).as_ref()),
    }
}

/// The tracker's list with no counts: the projects migrating to the
/// configured generation when gmaxd embeds it, else none, as a refused
/// migration is listed by neither.
fn untracked_status(home: &Path, configured: Option<&Generation>) -> Vec<Value> {
    let generation = crate::generation::project::ProjectGeneration::embedder(home.to_path_buf());
    if configured.is_none_or(|c| c.fingerprint != generation.generation.fingerprint) {
        return Vec::new();
    }
    generation.migrating_projects()
}

/// `embeddingMigrations.close()` at shutdown.
pub fn close() {
    if let Some(t) = TRACKER.get() {
        t.close();
    }
}

#[cfg(test)]
mod tests;
