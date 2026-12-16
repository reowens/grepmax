//! The project registry of `src/lib/utils/project-registry.ts`:
//! `<home>/projects.json`, an array of entries each checked by
//! `isProjectEntry`. Reads give the typed [`ProjectEntry`]; the writes
//! (`registerProject`, `stampProjectFullSync`, `removeProject`) work on each
//! entry's raw JSON object, so fields gmaxd does not model (`embedMode`,
//! `lastIndexed`, `chunkCount`, `rebuildId`, any later one) and the key order
//! survive a write, and run under proper-lockfile's lock on the file as
//! `withRegistryLock` takes it.

use super::{GEMMA2, Gemma2Contract, Generation, Identity, compute_fingerprint_with, js_number, js_trim, resolve_generation_with};
use anyhow::{Result, anyhow, bail};
use crate::sys::fs::OpenOptionsExt;
use serde_json::{Map, Value, json};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// `ProjectEntry`, the fields the generation reads plus the required ones.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectEntry {
    pub root: String,
    pub name: String,
    pub vector_dim: f64,
    pub model_tier: String,
    pub status: Option<String>,
    pub chunker_version: Option<f64>,
    pub embed_model: Option<String>,
    pub mlx_model: Option<String>,
    pub colbert_model: Option<String>,
    pub onnx_profile: Option<String>,
    pub embedding_fingerprint: Option<String>,
}

fn finite_number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `optionalNonEmptyString`: absent, or a non-empty string equal to its trim.
/// A JSON `null` is not absent.
fn optional_non_empty(v: Option<&Value>) -> bool {
    match v {
        None => true,
        Some(Value::String(s)) => !s.is_empty() && js_trim(s) == s,
        Some(_) => false,
    }
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

fn is_fingerprint_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `isProjectEntry`, returning the typed entry when it holds.
pub fn project_entry(entry: &Value) -> Option<ProjectEntry> {
    project_entry_with(entry, &GEMMA2)
}

/// `isProjectEntry` against a given gemma2 contract.
pub fn project_entry_with(entry: &Value, gemma: &Gemma2Contract) -> Option<ProjectEntry> {
    let v = entry.as_object()?;
    let non_empty = |k: &str| v.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let is_str = |k: &str| v.get(k).is_some_and(Value::is_string);
    let root = non_empty("root")?;
    let name = non_empty("name")?;
    let vector_dim = finite_number(v.get("vectorDim")).filter(|n| *n > 0.0)?;
    if !(is_str("modelTier") && is_str("embedMode") && is_str("lastIndexed")) {
        return None;
    }
    let status = match v.get("status") {
        None => None,
        Some(Value::String(s)) if matches!(s.as_str(), "registered" | "pending" | "indexed" | "error") => Some(s.clone()),
        Some(_) => return None,
    };
    if v.get("chunkCount").is_some() && !finite_number(v.get("chunkCount")).is_some_and(|n| n >= 0.0) {
        return None;
    }
    let chunker_version = match v.get("chunkerVersion") {
        None => None,
        Some(c) => Some(finite_number(Some(c)).filter(|n| n.fract() == 0.0 && *n >= 0.0)?),
    };
    for k in ["embedModel", "mlxModel", "colbertModel", "onnxProfile", "rebuildId"] {
        if !optional_non_empty(v.get(k)) {
            return None;
        }
    }
    let embedding_fingerprint = match v.get("embeddingFingerprint") {
        None => None,
        Some(Value::String(s)) if is_fingerprint_hex(s) => Some(s.clone()),
        Some(_) => return None,
    };
    let out = ProjectEntry {
        root,
        name,
        vector_dim,
        model_tier: opt_str(v.get("modelTier"))?,
        status,
        chunker_version,
        embed_model: opt_str(v.get("embedModel")),
        mlx_model: opt_str(v.get("mlxModel")),
        colbert_model: opt_str(v.get("colbertModel")),
        onnx_profile: opt_str(v.get("onnxProfile")),
        embedding_fingerprint,
    };
    if let Some(fp) = &out.embedding_fingerprint {
        let (Some(onnx), Some(mlx), Some(colbert)) = (&out.embed_model, &out.mlx_model, &out.colbert_model) else {
            return None;
        };
        let identity = Identity {
            tier: out.model_tier.clone(),
            vector_dim: out.vector_dim,
            onnx_model: onnx.clone(),
            mlx_model: mlx.clone(),
            colbert_model: colbert.clone(),
            onnx_profile: out.onnx_profile.clone(),
        };
        return (compute_fingerprint_with(&identity, gemma).ok()? == *fp).then_some(out);
    }
    // Unstamped records predate exact generation identities: the old tier
    // sanity checks.
    let mut input = Map::new();
    input.insert("modelTier".into(), json!(out.model_tier));
    input.insert("vectorDim".into(), super::js_number(out.vector_dim));
    if let Some(mlx) = &out.mlx_model {
        input.insert("mlxModel".into(), json!(mlx));
    }
    let generation = resolve_generation_with(&input, gemma).ok()?;
    let g = &generation.identity;
    let differs = |mine: &Option<String>, theirs: &str| mine.as_deref().is_some_and(|m| m != theirs);
    if differs(&out.embed_model, &g.onnx_model) || differs(&out.mlx_model, &g.mlx_model) || differs(&out.colbert_model, &g.colbert_model) {
        return None;
    }
    Some(out)
}

/// A registry entry as stored: the JSON object, in its key order.
pub type RawEntry = Map<String, Value>;

pub fn registry_path(home: &Path) -> PathBuf {
    home.join("projects.json")
}

/// `loadRegistry(<home>/projects.json)`: no file is an empty registry; an
/// unreadable file, bad JSON, a non-array or an invalid entry is an error.
pub fn load_registry(home: &Path) -> Result<Vec<ProjectEntry>> {
    Ok(load_raw(home)?.iter().filter_map(|e| project_entry(&Value::Object(e.clone()))).collect())
}

/// `fs.readFileSync(path)`'s error as Node words it: `open` fails with the
/// path, a directory fails at `read` without one.
fn read_error(e: &std::io::Error, path: &Path) -> String {
    if e.raw_os_error() == Some(libc::EISDIR) {
        return "EISDIR: illegal operation on a directory, read".into();
    }
    crate::cli::out::node_fs_error(e, "open", &path.to_string_lossy(), None)
}

/// `loadRegistry`, keeping each entry's JSON object.
pub fn load_raw(home: &Path) -> Result<Vec<RawEntry>> {
    let path = registry_path(home);
    crate::storage::ordinary(&path)?;
    let shown = path.display();
    let raw = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => bail!("Failed to read project registry {shown}: {}", read_error(&e, &path)),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => bail!("Invalid project registry JSON {shown}: {}", crate::js_json::parse_error(&raw).unwrap_or_else(|| e.to_string())),
    };
    let Value::Array(entries) = parsed else {
        bail!("Invalid project registry {shown}: expected an array");
    };
    entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| match (project_entry(&entry), entry) {
            (Some(_), Value::Object(m)) => Ok(m),
            _ => bail!("Invalid project registry entry at index {index} in {shown}"),
        })
        .collect()
}

impl ProjectEntry {
    /// Registration without indexing grants no search or watch permission.
    pub fn readable(&self) -> bool {
        !matches!(self.status.as_deref(), Some("registered" | "error"))
    }
}

/// Projects eligible for daemon reads.
pub fn readable_roots(home: &Path) -> Result<Vec<String>> {
    Ok(load_registry(home)?.into_iter().filter(|p| p.readable()).map(|p| p.root).collect())
}

/// `getProject(root)`.
pub fn get_project(home: &Path, root: &str) -> Result<Option<ProjectEntry>> {
    Ok(load_registry(home)?.into_iter().find(|p| p.root == root))
}

/// `getProject(root)` as its JSON object.
pub fn get_project_raw(home: &Path, root: &str) -> Result<Option<RawEntry>> {
    Ok(load_raw(home)?.into_iter().find(|e| root_of(e) == Some(root)))
}

fn root_of(e: &RawEntry) -> Option<&str> {
    e.get("root").and_then(Value::as_str)
}

/// `ProjectRegistryConflictError`, code `PROJECT_REGISTRY_CONFLICT`.
#[derive(Debug)]
pub struct RegistryConflict(pub String);

impl std::fmt::Display for RegistryConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RegistryConflict {}

impl RegistryConflict {
    pub const CODE: &'static str = "PROJECT_REGISTRY_CONFLICT";
}

/// A number as `JSON.stringify` writes it: serde keeps a parsed `1e3` as a
/// float and would print `1000.0`.
fn js_numbers(v: &mut Value) {
    match v {
        Value::Number(n) if !n.is_i64() && !n.is_u64() => {
            if let Some(f) = n.as_f64() {
                *v = js_number(f);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(js_numbers),
        Value::Object(m) => m.values_mut().for_each(js_numbers),
        _ => {}
    }
}

/// `saveRegistry`: `JSON.stringify(entries, null, 2)` and a newline to
/// `projects.json.tmp`, renamed over the registry.
fn save_registry(home: &Path, entries: &[RawEntry]) -> Result<()> {
    let path = registry_path(home);
    crate::storage::ordinary(&path)?;
    std::fs::create_dir_all(home)?;
    let mut value = Value::Array(entries.iter().cloned().map(Value::Object).collect());
    js_numbers(&mut value);
    let mut text = serde_json::to_string_pretty(&value)?;
    text.push('\n');
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    // A crashed writer can leave a temporary inode with the old mode. Unlink
    // the abandoned name under the registry lock and create a fresh inode.
    match std::fs::remove_file(&tmp) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    write_new_registry(Path::new(&tmp), text.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

fn write_new_registry(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?.write_all(bytes)
}

pub(super) fn ensure_registry(home: &Path) -> Result<()> {
    let path = registry_path(home);
    crate::storage::ordinary(&path)?;
    std::fs::create_dir_all(home)?;
    if !path.exists() {
        match write_new_registry(&path, b"[]\n") {
            Ok(()) => (),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// How long a registry write waits for another process's lock, polling every
/// `REGISTRY_LOCK_POLL`; `REGISTRY_LOCK_WAIT_MS` in Node.
const REGISTRY_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(1_000);
const REGISTRY_LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// `withRegistryLock`: the registry file is created as `[]` if missing, then
/// locked. A lock another process holds (a daemon stamping a sync while
/// `gmax add` absorbs projects) is waited for up to `REGISTRY_LOCK_WAIT`,
/// then is an error, ELOCKED as `lockSync` throws it. The daemon's threads
/// (each watcher's reindex and the commands) take turns first, as Node's 1
/// thread runs its synchronous writes one after another and never finds its
/// own lock held.
fn with_registry_lock<T>(home: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    static IN_PROCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = IN_PROCESS.lock().unwrap_or_else(|e| e.into_inner());
    ensure_registry(home)?;
    let path = registry_path(home);
    let deadline = std::time::Instant::now() + REGISTRY_LOCK_WAIT;
    let mut f = Some(f);
    let mut out = None;
    loop {
        let held = crate::lease::lock::with_file_lock(&path, || {
            out = f.take().map(|f| f());
            Ok(())
        })?;
        if held.is_some() || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(REGISTRY_LOCK_POLL);
    }
    out.unwrap_or_else(|| Err(anyhow!("Lock file is already being held")))
}

pub const WORKTREE_REFUSAL: &str = "gmax does not index git worktrees \u{2014} they duplicate the repository they were cut from. Add the main repository root instead.";

/// `isGitWorktreeRoot`: `<root>/.git` is a file whose `gitdir:` line points
/// into a repository's `.git/worktrees/`.
pub fn is_git_worktree_root(root: &str) -> bool {
    let git = Path::new(&crate::walk::node_path::resolve(root)).join(".git");
    if !std::fs::metadata(&git).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(bytes) = std::fs::read(&git) else { return false };
    let contents = String::from_utf8_lossy(&bytes);
    static GITDIR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^gitdir:\s*(.+)$").unwrap());
    static WORKTREES: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(^|/)\.git/worktrees/").unwrap());
    let Some(m) = GITDIR.captures(&contents).and_then(|c| c.get(1)) else { return false };
    let gitdir = js_trim(m.as_str()).replace('\\', "/");
    WORKTREES.is_match(&gitdir)
}

fn realpath(p: &str) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// `registerProject(entry)`: the entry replaces the one with its root, or is
/// appended. A new git worktree root, or a root that resolves to another
/// registered project's, is refused. Afterwards the root leaves the
/// declined list (`clearDeclined`), whose errors are ignored.
pub fn register_project(home: &Path, entry: &RawEntry) -> Result<()> {
    if project_entry(&Value::Object(entry.clone())).is_none() {
        bail!("Invalid project registry entry");
    }
    let root = root_of(entry).unwrap_or_default().to_string();
    with_registry_lock(home, || {
        let mut entries = load_raw(home)?;
        if !entries.iter().any(|e| root_of(e) == Some(&root)) && is_git_worktree_root(&root) {
            bail!("{WORKTREE_REFUSAL} ({root})");
        }
        if let Some(canonical) = realpath(&root) {
            let duplicate = entries
                .iter()
                .filter_map(root_of)
                .find(|existing| *existing != root && realpath(existing).as_ref() == Some(&canonical));
            if let Some(duplicate) = duplicate {
                bail!("Project root resolves to already registered project {duplicate}");
            }
        }
        match entries.iter().position(|e| root_of(e) == Some(&root)) {
            Some(i) => entries[i] = entry.clone(),
            None => entries.push(entry.clone()),
        }
        save_registry(home, &entries)
    })?;
    let _ = clear_declined(&root, home);
    Ok(())
}

/// `FullSyncProjectStamp`. The expectations are `undefined` when `None`;
/// `Some(None)` expects the field absent (`null`).
#[derive(Debug, Clone)]
pub struct FullSyncStamp {
    pub root: String,
    pub name: Option<String>,
    pub generation: Generation,
    pub embed_mode: String,
    pub chunk_count: f64,
    pub chunker_version: f64,
    pub indexed_at: Option<String>,
    pub expected_fingerprint: Option<Option<String>>,
    pub expected_rebuild_id: Option<Option<String>>,
}

/// `new Date().toISOString()`.
pub fn iso_now() -> String {
    let ms = crate::walk::watch::recovery::now_ms() as i64;
    chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `stampProjectFullSync(stamp)`: the previous entry's fields kept in their
/// places, the stamped ones set (`{ ...previous, root, name, ... }`), and
/// `rebuildId` dropped.
pub fn stamp_project_full_sync(home: &Path, stamp: &FullSyncStamp) -> Result<RawEntry> {
    with_registry_lock(home, || {
        let mut entries = load_raw(home)?;
        let idx = entries.iter().position(|e| root_of(e) == Some(&stamp.root));
        let previous = idx.map(|i| entries[i].clone());
        let prev_str = |k: &str| previous.as_ref().and_then(|p| p.get(k)).and_then(Value::as_str).map(str::to_string);
        if prev_str("rebuildId").is_some_and(|r| !r.is_empty()) && stamp.expected_rebuild_id.is_none() {
            return Err(RegistryConflict("Project is reserved by an active rebuild".into()).into());
        }
        if let Some(expected) = &stamp.expected_fingerprint {
            if prev_str("embeddingFingerprint") != *expected {
                return Err(RegistryConflict("Project embedding fingerprint changed during indexing".into()).into());
            }
        }
        if let Some(expected) = &stamp.expected_rebuild_id {
            if prev_str("rebuildId") != *expected {
                return Err(RegistryConflict("Project rebuild identity changed during indexing".into()).into());
            }
        }
        let g = &stamp.generation.identity;
        let name = stamp.name.clone().or_else(|| prev_str("name")).unwrap_or_else(|| crate::walk::node_path::basename(&stamp.root).to_string());
        let mut entry = previous.clone().unwrap_or_default();
        let mut set = |k: &str, v: Option<Value>| match v {
            Some(v) => {
                entry.insert(k.to_string(), v);
            }
            None => {
                entry.shift_remove(k);
            }
        };
        set("root", Some(json!(stamp.root)));
        set("name", Some(json!(name)));
        set("vectorDim", Some(js_number(g.vector_dim)));
        set("modelTier", Some(json!(g.tier)));
        set("embedMode", Some(json!(stamp.embed_mode)));
        set("embedModel", Some(json!(g.onnx_model)));
        set("mlxModel", Some(json!(g.mlx_model)));
        set("colbertModel", Some(json!(g.colbert_model)));
        set("onnxProfile", g.onnx_profile.as_ref().map(|p| json!(p)));
        set("embeddingFingerprint", Some(json!(stamp.generation.fingerprint)));
        set("lastIndexed", Some(json!(stamp.indexed_at.clone().unwrap_or_else(iso_now))));
        set("chunkCount", Some(js_number(stamp.chunk_count)));
        set("status", Some(json!("indexed")));
        set("chunkerVersion", Some(js_number(stamp.chunker_version)));
        entry.shift_remove("rebuildId");
        if project_entry(&Value::Object(entry.clone())).is_none() {
            bail!("Invalid full-sync project stamp");
        }
        match idx {
            Some(i) => entries[i] = entry.clone(),
            None => entries.push(entry.clone()),
        }
        save_registry(home, &entries)?;
        Ok(entry)
    })
}

/// `removeProject(root)`.
pub fn remove_project(home: &Path, root: &str) -> Result<()> {
    with_registry_lock(home, || {
        let entries: Vec<RawEntry> = load_raw(home)?.into_iter().filter(|e| root_of(e) != Some(root)).collect();
        save_registry(home, &entries)
    })
}

/// `canonical(dir)` of the hooks' `repo-status.js`: the real path, else the
/// resolved one.
fn canonical(dir: &str) -> String {
    match crate::walk::node_path::realpath(dir) {
        Ok(p) => p,
        Err(_) => crate::walk::node_path::resolve(dir),
    }
}

/// `within(root, dir)`.
fn within(root: &str, dir: &str) -> bool {
    crate::walk::node_path::rel_inside(&crate::walk::node_path::relative(root, dir))
}

/// `clearDeclined(dir, home)` from `plugins/grepmax/hooks/repo-status.js`:
/// drops every declined root inside `dir` from `<home>/declined.json`.
/// Returns how many went.
pub fn clear_declined(dir: &str, home: &Path) -> Result<usize> {
    let root = canonical(dir);
    let file = home.join("declined.json");
    let roots: Vec<String> = std::fs::read(&file)
        .ok()
        .filter(|b| b.len() <= 1024 * 1024)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("roots").and_then(Value::as_array).cloned())
        .map(|a| a.into_iter().filter_map(|r| r.as_str().filter(|s| crate::walk::node_path::is_absolute(s)).map(str::to_string)).collect())
        .unwrap_or_default();
    let kept: Vec<&String> = roots.iter().filter(|entry| !within(&root, &canonical(entry))).collect();
    if kept.len() != roots.len() {
        std::fs::create_dir_all(home)?;
        let tmp = home.join(format!("declined.json.{}.tmp", std::process::id()));
        let mut text = serde_json::to_string_pretty(&json!({ "roots": kept }))?;
        text.push('\n');
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &file)?;
    }
    Ok(roots.len() - kept.len())
}

pub mod cli;
pub mod rebuild;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn within_on_windows() {
        crate::paths::as_windows(|| {
            assert!(within(r"C:\p", r"C:\p\a"));
            assert!(!within(r"C:\p\a", r"C:\p\b"));
            assert!(!within(r"C:\p", r"D:\p\a"));
        });
    }
}
