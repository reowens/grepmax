//! The rebuild journal's write side in `project-registry.ts`:
//! `reserveProjectsForRebuild`, `markProjectRebuildDropping`,
//! `completeProjectRebuild` and `restoreProjectsAfterRebuild`, with
//! `loadRebuildJournal`, `saveRebuildJournal` and `removeRebuildJournal`.
//! The journal is `<home>/rebuild-journal.json`, written through
//! `<journal>.<rebuildId>.tmp` (created exclusively) and a rename; every
//! change runs under the registry lock.

use super::{RawEntry, RegistryConflict, js_numbers, load_raw, project_entry, root_of, save_registry, with_registry_lock};
use crate::generation::{Generation, js_number};
use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const JOURNAL: &str = "rebuild-journal.json";

/// `ProjectRebuildReservation`.
#[derive(Debug, Clone)]
pub struct Reservation {
    pub rebuild_id: String,
    pub previous: Vec<RawEntry>,
    pub reserved: Vec<RawEntry>,
}

fn journal_path(home: &Path) -> PathBuf {
    home.join(JOURNAL)
}

enum Read {
    Missing,
    Journal(Map<String, Value>),
}

/// `parseRebuildJournal`: a missing file is told apart (Node's ENOENT).
fn parse_journal(path: &Path) -> Result<Read> {
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
        Err(e) => bail!("Invalid rebuild journal {}: {e}", path.display()),
    };
    let v: Value = serde_json::from_slice(&raw).map_err(|e| anyhow!("Invalid rebuild journal {}: {e}", path.display()))?;
    let Value::Object(o) = v else { bail!("Invalid rebuild journal {}", path.display()) };
    let entries = |k: &str| o.get(k).and_then(Value::as_array).is_some_and(|a| a.iter().all(|e| project_entry(e).is_some()));
    let valid = o.get("rebuildId").is_some_and(Value::is_string)
        && matches!(o.get("phase").and_then(Value::as_str), Some("reserved" | "dropping"))
        && o.get("targetFingerprint").is_some_and(Value::is_string)
        && entries("previous")
        && entries("reserved");
    if !valid {
        bail!("Invalid rebuild journal {}", path.display());
    }
    Ok(Read::Journal(o))
}

/// `loadRebuildJournal`: an invalid temp journal is deleted, 1 valid temp is
/// promoted over the journal (when the journal is absent or has its id), and
/// more than 1 is an error.
fn load_journal(home: &Path) -> Result<Option<Map<String, Value>>> {
    let path = journal_path(home);
    let prefix = format!("{JOURNAL}.");
    let temps: Vec<PathBuf> = match std::fs::read_dir(home) {
        Ok(dir) => dir
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&prefix) && n.ends_with(".tmp"))
            .map(|n| home.join(n))
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let mut valid: Vec<(PathBuf, Map<String, Value>)> = Vec::new();
    for temp in temps {
        match parse_journal(&temp) {
            Ok(Read::Journal(j)) => valid.push((temp, j)),
            _ => {
                let _ = std::fs::remove_file(&temp);
            }
        }
    }
    if valid.len() > 1 {
        bail!("Multiple rebuild journal temp files found in {}", home.display());
    }
    if let Some((temp, candidate)) = valid.pop() {
        if let Read::Journal(current) = parse_journal(&path)?
            && current.get("rebuildId") != candidate.get("rebuildId")
        {
            bail!("Rebuild journal temp identity changed");
        }
        std::fs::rename(&temp, &path)?;
    }
    Ok(match parse_journal(&path)? {
        Read::Missing => None,
        Read::Journal(j) => Some(j),
    })
}

/// `saveRebuildJournal`: `JSON.stringify(journal, null, 2)` and a newline to
/// a temp file created exclusively, renamed over the journal.
fn save_journal(home: &Path, journal: &Map<String, Value>) -> Result<()> {
    std::fs::create_dir_all(home)?;
    let id = journal.get("rebuildId").and_then(Value::as_str).unwrap_or_default();
    let mut temp = journal_path(home).into_os_string();
    temp.push(format!(".{id}.tmp"));
    let mut value = Value::Object(journal.clone());
    js_numbers(&mut value);
    let mut text = serde_json::to_string_pretty(&value)?;
    text.push('\n');
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
    f.write_all(text.as_bytes())?;
    drop(f);
    std::fs::rename(&temp, journal_path(home))?;
    Ok(())
}

/// `removeRebuildJournal(rebuildId)`: only the journal with this id goes.
fn remove_journal(home: &Path, rebuild_id: &str) -> Result<()> {
    let current = load_journal(home)?;
    if current.as_ref().and_then(|j| j.get("rebuildId")).and_then(Value::as_str) != Some(rebuild_id) {
        return Ok(());
    }
    match std::fs::remove_file(journal_path(home)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// `{ ...entry, vectorDim, modelTier, embedModel, mlxModel, colbertModel,
/// onnxProfile, embeddingFingerprint, status: "pending", rebuildId }`; an
/// `undefined` profile leaves no key.
fn reserved_entry(entry: &RawEntry, generation: &Generation, rebuild_id: &str) -> RawEntry {
    let g = &generation.identity;
    let mut e = entry.clone();
    e.insert("vectorDim".into(), js_number(g.vector_dim));
    e.insert("modelTier".into(), json!(g.tier));
    e.insert("embedModel".into(), json!(g.onnx_model));
    e.insert("mlxModel".into(), json!(g.mlx_model));
    e.insert("colbertModel".into(), json!(g.colbert_model));
    match &g.onnx_profile {
        Some(p) => {
            e.insert("onnxProfile".into(), json!(p));
        }
        None => {
            e.shift_remove("onnxProfile");
        }
    }
    e.insert("embeddingFingerprint".into(), json!(generation.fingerprint));
    e.insert("status".into(), json!("pending"));
    e.insert("rebuildId".into(), json!(rebuild_id));
    e
}

fn entries_value(entries: &[RawEntry]) -> Value {
    Value::Array(entries.iter().cloned().map(Value::Object).collect())
}

fn entries_of(journal: &Map<String, Value>, key: &str) -> Vec<RawEntry> {
    journal.get(key).and_then(Value::as_array).map_or_else(Vec::new, |a| a.iter().filter_map(|e| e.as_object().cloned()).collect())
}

fn has_rebuild_id(e: &RawEntry) -> bool {
    e.get("rebuildId").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
}

/// Registration-only entries stay in the registry, outside the journal and work list.
fn save_reservation(home: &Path, entries: &[RawEntry], reserved: &[RawEntry]) -> Result<()> {
    let by_root: HashMap<_, _> = reserved.iter().map(|e| (root_of(e), e)).collect();
    let merged: Vec<_> = entries.iter().map(|e| by_root.get(&root_of(e)).copied().unwrap_or(e).clone()).collect();
    save_registry(home, &merged)
}

fn registration_only(e: &RawEntry) -> bool {
    e.get("status").and_then(Value::as_str) == Some("registered")
}

/// `reserveProjectsForRebuild(generation)`: every eligible project goes
/// to `pending` on the target generation under 1 rebuild id, and the journal
/// keeps the entries as they were. An unfinished journal for the same
/// target is resumed.
pub fn reserve_projects_for_rebuild(home: &Path, generation: &Generation) -> Result<Reservation> {
    with_registry_lock(home, || {
        let all = load_raw(home)?;
        let entries: Vec<_> = all.iter().filter(|e| !registration_only(e)).cloned().collect();
        if entries.iter().filter_map(root_of).any(crate::walk::private::blocked) {
            bail!(crate::walk::private::REFUSAL);
        }
        if let Some(existing) = load_journal(home)? {
            if existing.get("targetFingerprint").and_then(Value::as_str) != Some(generation.fingerprint.as_str()) {
                return Err(RegistryConflict("Configured embedding changed during an unfinished rebuild".into()).into());
            }
            let rebuild_id = existing.get("rebuildId").and_then(Value::as_str).unwrap_or_default().to_string();
            let previous_by_root: HashMap<String, RawEntry> = entries_of(&existing, "previous")
                .into_iter()
                .filter_map(|e| root_of(&e).map(str::to_string).map(|r| (r, e.clone())))
                .collect();
            let previous: Vec<RawEntry> = entries
                .iter()
                .map(|e| root_of(e).and_then(|r| previous_by_root.get(r)).cloned().unwrap_or_else(|| e.clone()))
                .collect();
            let resumed: Vec<RawEntry> = entries.iter().map(|e| reserved_entry(e, generation, &rebuild_id)).collect();
            let mut journal = existing.clone();
            journal.insert("previous".into(), entries_value(&previous));
            journal.insert("reserved".into(), entries_value(&resumed));
            save_journal(home, &journal)?;
            save_reservation(home, &all, &resumed)?;
            return Ok(Reservation { rebuild_id, previous, reserved: resumed });
        }
        if entries.iter().any(has_rebuild_id) {
            return Err(RegistryConflict("A project is already reserved by an active rebuild".into()).into());
        }
        let rebuild_id = uuid::Uuid::new_v4().to_string();
        let reserved: Vec<RawEntry> = entries.iter().map(|e| reserved_entry(e, generation, &rebuild_id)).collect();
        if !reserved.iter().all(|e| project_entry(&Value::Object(e.clone())).is_some()) {
            bail!("Invalid rebuild generation reservation");
        }
        let mut journal = Map::new();
        journal.insert("rebuildId".into(), json!(rebuild_id));
        journal.insert("phase".into(), json!("reserved"));
        journal.insert("targetFingerprint".into(), json!(generation.fingerprint));
        journal.insert("previous".into(), entries_value(&entries));
        journal.insert("reserved".into(), entries_value(&reserved));
        save_journal(home, &journal)?;
        if let Err(e) = save_reservation(home, &all, &reserved) {
            let _ = remove_journal(home, &rebuild_id);
            return Err(e);
        }
        Ok(Reservation { rebuild_id, previous: entries, reserved })
    })
}

/// `restoreProjectsAfterRebuild(reservation)`: each entry still under this
/// rebuild gets its previous entry back; the journal goes.
pub fn restore_projects_after_rebuild(home: &Path, reservation: &Reservation) -> Result<()> {
    with_registry_lock(home, || {
        let entries = load_raw(home)?;
        let previous_by_root: HashMap<&str, &RawEntry> =
            reservation.previous.iter().filter_map(|e| root_of(e).map(|r| (r, e))).collect();
        let mut changed = false;
        let restored: Vec<RawEntry> = entries
            .iter()
            .map(|e| {
                if e.get("rebuildId").and_then(Value::as_str) != Some(reservation.rebuild_id.as_str()) {
                    return e.clone();
                }
                match root_of(e).and_then(|r| previous_by_root.get(r)) {
                    Some(p) => {
                        changed = true;
                        (*p).clone()
                    }
                    None => e.clone(),
                }
            })
            .collect();
        if changed {
            save_registry(home, &restored)?;
        }
        remove_journal(home, &reservation.rebuild_id)
    })
}

/// `markProjectRebuildDropping(reservation)`: the journal's phase becomes
/// `dropping` before the table is dropped.
pub fn mark_project_rebuild_dropping(home: &Path, reservation: &Reservation) -> Result<()> {
    with_registry_lock(home, || {
        let journal = load_journal(home)?;
        let Some(mut journal) = journal.filter(|j| j.get("rebuildId").and_then(Value::as_str) == Some(reservation.rebuild_id.as_str()))
        else {
            return Err(RegistryConflict("Project rebuild journal identity changed".into()).into());
        };
        journal.insert("phase".into(), json!("dropping"));
        save_journal(home, &journal)
    })
}

/// `completeProjectRebuild(rebuildId)`: refused while an entry still carries
/// the id; then the journal goes.
pub fn complete_project_rebuild(home: &Path, rebuild_id: &str) -> Result<()> {
    with_registry_lock(home, || {
        if load_raw(home)?.iter().any(|e| e.get("rebuildId").and_then(Value::as_str) == Some(rebuild_id)) {
            return Err(RegistryConflict("Cannot complete rebuild while projects remain pending".into()).into());
        }
        remove_journal(home, rebuild_id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::embedder_generation;
    use crate::generation::project::rebuild_pending;
    use crate::generation::registry::{FullSyncStamp, stamp_project_full_sync};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmaxd-rebuild-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_registry(home: &Path, entries: Value) {
        std::fs::write(home.join("projects.json"), serde_json::to_string_pretty(&entries).unwrap() + "\n").unwrap();
    }

    fn registry(home: &Path) -> Vec<RawEntry> {
        load_raw(home).unwrap()
    }

    fn two(home: &Path) {
        write_registry(
            home,
            json!([
                {"root": "/a", "name": "a", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu", "lastIndexed": "t", "status": "indexed"},
                {"root": "/b", "name": "b", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu", "lastIndexed": "t", "chunkCount": 4},
            ]),
        );
    }

    fn stamp(root: &str, r: &Reservation, g: &Generation) -> FullSyncStamp {
        FullSyncStamp {
            root: root.into(),
            name: None,
            generation: g.clone(),
            embed_mode: "cpu".into(),
            chunk_count: 1.0,
            chunker_version: 7.0,
            indexed_at: Some("2026-12-09T00:00:00.000Z".into()),
            expected_fingerprint: Some(Some(g.fingerprint.clone())),
            expected_rebuild_id: Some(Some(r.rebuild_id.clone())),
        }
    }

    #[test]
    fn a_reservation_marks_every_project_and_writes_the_journal() {
        let home = scratch("reserve");
        two(&home);
        let g = embedder_generation();
        let r = reserve_projects_for_rebuild(&home, &g).unwrap();
        let after = registry(&home);
        assert_eq!(after.len(), 2);
        for e in &after {
            assert_eq!(e["status"], "pending");
            assert_eq!(e["rebuildId"], json!(r.rebuild_id));
            assert_eq!(e["embeddingFingerprint"], json!(g.fingerprint));
        }
        // The entry's own keys keep their places; the new ones follow in Node's order.
        let keys: Vec<&String> = after[1].keys().collect();
        assert_eq!(
            keys,
            ["root", "name", "vectorDim", "modelTier", "embedMode", "lastIndexed", "chunkCount", "embedModel", "mlxModel",
                "colbertModel", "onnxProfile", "embeddingFingerprint", "status", "rebuildId"]
        );
        let journal: Value = serde_json::from_slice(&std::fs::read(home.join(JOURNAL)).unwrap()).unwrap();
        let jkeys: Vec<&String> = journal.as_object().unwrap().keys().collect();
        assert_eq!(jkeys, ["rebuildId", "phase", "targetFingerprint", "previous", "reserved"]);
        assert_eq!(journal["phase"], "reserved");
        assert_eq!(journal["previous"][1]["chunkCount"], 4);
        assert!(rebuild_pending(&home));
        // A second reservation for the same target resumes the same rebuild.
        let again = reserve_projects_for_rebuild(&home, &g).unwrap();
        assert_eq!(again.rebuild_id, r.rebuild_id);
        assert_eq!(again.previous[0]["status"], "indexed");
    }

    #[test]
    fn dropping_then_complete_after_every_stamp() {
        let home = scratch("complete");
        two(&home);
        let g = embedder_generation();
        let r = reserve_projects_for_rebuild(&home, &g).unwrap();
        mark_project_rebuild_dropping(&home, &r).unwrap();
        let journal: Value = serde_json::from_slice(&std::fs::read(home.join(JOURNAL)).unwrap()).unwrap();
        assert_eq!(journal["phase"], "dropping");
        stamp_project_full_sync(&home, &stamp("/a", &r, &g)).unwrap();
        let refused = complete_project_rebuild(&home, &r.rebuild_id).unwrap_err();
        assert_eq!(refused.to_string(), "Cannot complete rebuild while projects remain pending");
        stamp_project_full_sync(&home, &stamp("/b", &r, &g)).unwrap();
        complete_project_rebuild(&home, &r.rebuild_id).unwrap();
        assert!(!home.join(JOURNAL).exists());
        assert!(!rebuild_pending(&home));
        assert!(registry(&home).iter().all(|e| e["status"] == "indexed" && e.get("rebuildId").is_none()));
    }

    #[test]
    fn registration_survives_reservation_resume_and_restore() {
        let home = scratch("registration");
        two(&home);
        let mut initial = registry(&home);
        initial[1].insert("status".into(), json!("registered"));
        initial[1].insert("chunkCount".into(), json!(0));
        save_registry(&home, &initial).unwrap();
        let initial = registry(&home);
        let g = embedder_generation();
        let first = reserve_projects_for_rebuild(&home, &g).unwrap();
        let resumed = reserve_projects_for_rebuild(&home, &g).unwrap();
        for r in [&first, &resumed] {
            assert_eq!(r.previous.as_slice(), &initial[..1]);
            assert_eq!(r.reserved.len(), 1);
            assert_eq!(registry(&home)[1], initial[1]);
        }
        restore_projects_after_rebuild(&home, &resumed).unwrap();
        assert_eq!(registry(&home), initial);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_restore_puts_the_previous_entries_back() {
        let home = scratch("restore");
        two(&home);
        let before = std::fs::read(home.join("projects.json")).unwrap();
        let r = reserve_projects_for_rebuild(&home, &embedder_generation()).unwrap();
        restore_projects_after_rebuild(&home, &r).unwrap();
        assert_eq!(registry(&home), load_raw_bytes(&before));
        assert!(!home.join(JOURNAL).exists());
    }

    fn load_raw_bytes(bytes: &[u8]) -> Vec<RawEntry> {
        serde_json::from_slice::<Vec<RawEntry>>(bytes).unwrap()
    }

    #[test]
    fn a_project_already_reserved_without_a_journal_is_refused() {
        let home = scratch("conflict");
        write_registry(
            &home,
            json!([{"root": "/a", "name": "a", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu", "lastIndexed": "t", "rebuildId": "x"}]),
        );
        let e = reserve_projects_for_rebuild(&home, &embedder_generation()).unwrap_err();
        assert_eq!(e.to_string(), "A project is already reserved by an active rebuild");
    }

    #[test]
    fn temp_journals_are_promoted_or_removed() {
        let home = scratch("temps");
        two(&home);
        let r = reserve_projects_for_rebuild(&home, &embedder_generation()).unwrap();
        let journal = std::fs::read(home.join(JOURNAL)).unwrap();
        std::fs::remove_file(home.join(JOURNAL)).unwrap();
        std::fs::write(home.join(format!("{JOURNAL}.{}.tmp", r.rebuild_id)), &journal).unwrap();
        std::fs::write(home.join(format!("{JOURNAL}.junk.tmp")), b"{").unwrap();
        let loaded = load_journal(&home).unwrap().unwrap();
        assert_eq!(loaded["rebuildId"], json!(r.rebuild_id));
        assert!(home.join(JOURNAL).exists());
        assert!(!home.join(format!("{JOURNAL}.junk.tmp")).exists());
    }
}
