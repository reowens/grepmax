//! The registry reads made for 1 project: `getProject`, the stale-generation
//! refusal of `initialSync` (`syncer.ts`) and `watchProjectWithinOperation`
//! (`daemon.ts`), `migrationTarget` as `ProjectBatchProcessor` re-reads it,
//! the migrating projects `ping` lists, and `hasUnfinishedProjectRebuild`.

use super::registry::{ProjectEntry, load_registry, project_entry};
use super::{
    CHUNKER_VERSION, GEMMA2, Generation, State, compare_generation, embedder_generation, generation_mark,
    migration_target,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const STALE_REFUSAL: &str =
    "project embedding generation is stale; run gmax repair --rebuild to rebuild the whole corpus";

/// `getProject(root)`: the entry whose root equals `root`.
fn get_project(home: &Path, root: &str) -> Result<Option<ProjectEntry>> {
    Ok(load_registry(home)?.into_iter().find(|e| e.root == root))
}

/// The generation the worker runs and the gmax home whose registry holds
/// the project, as the daemon's `activeGeneration` and `PATHS.globalRoot`.
#[derive(Debug, Clone)]
pub struct ProjectGeneration {
    pub home: PathBuf,
    pub generation: Generation,
}

impl ProjectGeneration {
    /// The generation `crate::embed::Embedder` runs, against `home`.
    pub fn embedder(home: PathBuf) -> Self {
        ProjectGeneration { home, generation: embedder_generation() }
    }

    /// The registry is read only when the mark written on each entry is
    /// this generation's own: a target from another generation than the
    /// mark would send every file back for reprocessing on every pass. A
    /// run given another mark (`--generation-mark`) reads no registry.
    pub fn for_mark(mark: Option<&str>) -> Option<Self> {
        let g = Self::embedder(super::default_home());
        (mark == Some(g.mark().as_str())).then_some(g)
    }

    /// `embeddingGenerationMark(generation)`.
    pub fn mark(&self) -> String {
        generation_mark(&self.generation.fingerprint, CHUNKER_VERSION as f64)
    }

    /// `initialSync`'s opening: a registered project whose generation is
    /// stale is refused, whatever its status, and a comparison that fails is
    /// an error; then the migration target.
    pub fn sync_target(&self, root: &str) -> Result<Option<String>> {
        let project = get_project(&self.home, root)?;
        if let Some(p) = &project {
            let (_, state) = compare_generation(p, &self.generation, CHUNKER_VERSION as f64, &GEMMA2)?;
            if state == State::Stale {
                bail!(STALE_REFUSAL);
            }
        }
        Ok(migration_target(project.as_ref(), Some(&self.generation)))
    }

    /// `migrationTarget(getProject(root), generation)`.
    pub fn target(&self, root: &str) -> Result<Option<String>> {
        Ok(migration_target(get_project(&self.home, root)?.as_ref(), Some(&self.generation)))
    }

    /// `watchProjectWithinOperation`: an indexed project on a stale
    /// generation is not watched.
    pub fn refuse_stale_watch(&self, root: &str) -> Result<()> {
        let Some(p) = get_project(&self.home, root)? else { return Ok(()) };
        if p.status.as_deref() != Some("indexed") {
            return Ok(());
        }
        let (_, state) = compare_generation(&p, &self.generation, CHUNKER_VERSION as f64, &GEMMA2)?;
        if state == State::Stale {
            bail!(STALE_REFUSAL);
        }
        Ok(())
    }

    /// `embeddingMigrationStatus` with no counts: each registered project
    /// migrating to this generation in place, its counts null, as Node
    /// answers before a project's first count. A daemon answers from
    /// `crate::daemon::migration`; this is its answer without a tracker. A
    /// registry that cannot be read lists none.
    pub fn migrating_projects(&self) -> Vec<Value> {
        let Ok(projects) = load_registry(&self.home) else { return Vec::new() };
        projects
            .iter()
            .filter(|p| migration_target(Some(p), Some(&self.generation)).is_some())
            .map(|p| json!({"root": p.root, "filesDone": null, "filesLeft": null, "filesFailed": null}))
            .collect()
    }
}

/// `ProjectBatchProcessor.migrationTarget()` for 1 root, which Node reads
/// from the registry at each batch: read again whenever `projects.json`
/// changes (its inode, size or modification time), else answered from the
/// last read.
pub struct CachedTarget {
    generation: ProjectGeneration,
    root: String,
    last: Option<(Option<RegistryStamp>, Option<String>)>,
}

type RegistryStamp = (u64, i64, i64, u64);

impl CachedTarget {
    pub fn new(generation: ProjectGeneration, root: &str) -> Self {
        CachedTarget { generation, root: root.to_string(), last: None }
    }

    pub fn get(&mut self) -> Result<Option<String>> {
        use crate::sys::fs::MetadataExt;
        let stamp = std::fs::metadata(self.generation.home.join("projects.json"))
            .ok()
            .map(|m| (m.ino(), m.mtime(), m.mtime_nsec(), m.size()));
        if let Some((last, target)) = &self.last
            && *last == stamp
        {
            return Ok(target.clone());
        }
        let target = self.generation.target(&self.root)?;
        self.last = Some((stamp, target.clone()));
        Ok(target)
    }
}

const REBUILD_JOURNAL: &str = "rebuild-journal.json";

/// `parseRebuildJournal`.
fn parse_rebuild_journal(path: &Path) -> Result<()> {
    let raw = std::fs::read(path)?;
    let v: Value = serde_json::from_slice(&raw)?;
    let o = v.as_object().ok_or_else(|| anyhow!("Invalid rebuild journal"))?;
    let entries = |k: &str| o.get(k).and_then(Value::as_array).is_some_and(|a| a.iter().all(|e| project_entry(e).is_some()));
    let valid = o.get("rebuildId").is_some_and(Value::is_string)
        && matches!(o.get("phase").and_then(Value::as_str), Some("reserved" | "dropping"))
        && o.get("targetFingerprint").is_some_and(Value::is_string)
        && entries("previous")
        && entries("reserved");
    if !valid {
        bail!("Invalid rebuild journal {}", path.display());
    }
    Ok(())
}

/// `hasUnfinishedRebuild`: `hasUnfinishedProjectRebuild` read without
/// writing a journal. A journal file (valid or not) or a valid temp journal
/// that `loadRebuildJournal` would promote is a rebuild; any error answers
/// true. As `withRegistryLock` does, a missing `projects.json` is created
/// empty first. Node also takes the registry lock, deletes invalid temps and
/// promotes the valid one; gmaxd does neither, and a held lock is not seen.
pub fn rebuild_pending(home: &Path) -> bool {
    let registry = home.join("projects.json");
    if !registry.exists() {
        use std::io::Write;
        let created = std::fs::create_dir_all(home)
            .and_then(|()| std::fs::OpenOptions::new().write(true).create_new(true).open(&registry))
            .and_then(|mut f| f.write_all(b"[]\n"));
        if created.is_err_and(|e| e.kind() != std::io::ErrorKind::AlreadyExists) {
            return true;
        }
    }
    let prefix = format!("{REBUILD_JOURNAL}.");
    let temps: Vec<PathBuf> = match std::fs::read_dir(home) {
        Ok(dir) => dir
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&prefix) && n.ends_with(".tmp"))
            .map(|n| home.join(n))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return true,
    };
    if temps.iter().any(|t| parse_rebuild_journal(t).is_ok()) {
        return true;
    }
    match std::fs::metadata(home.join(REBUILD_JOURNAL)) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests;
