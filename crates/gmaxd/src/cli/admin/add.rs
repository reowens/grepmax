//! `src/commands/add.ts`: refuse blocked roots and worktrees, absorb child
//! projects on `--force`, write the marker and a pending entry, then index
//! through the daemon's `add`, or in-process when no daemon may be started
//! or none came up (`no_daemon`). A run that indexes on an embedding
//! generation that does not resolve with no daemon is refused before
//! anything is written (`no_daemon::refusal`). Missing models and grammars are downloaded first
//! (`download.rs`), as Node's `ensureSetup` and `ensureGrammars` do.

use super::index_local::{Progress, Spinner, local_sync, stamp};
use super::procs::{is_process_running, watcher_for_project};
use super::{basename, js_str, local_store_write, opt_arg, store_mutation_check};
use crate::cli::commands::flag;
use crate::cli::home::{cwd, global_root};
use crate::cli::ipc;
use crate::cli::out::{error, js_number, log, warn};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, format_cli_error_guidance};
use crate::cli::store_access::{daemon_bypassed, store_write_denied_notice};
use crate::generation::registry::{RawEntry, RegistryConflict, WORKTREE_REFUSAL, is_git_worktree_root, load_raw, register_project, remove_project};
use crate::walk::node_path::{dirname, resolve};
use serde_json::{Map, Value, json};

pub(crate) const BLOCKED_ROOTS_DESCRIPTION: &str = "home, /, /Users, /tmp, /private, /var, /usr, /opt, /etc, /System, /Library, /Applications";

fn home_dir() -> String {
    crate::sys::host::home_dir()
}

/// `isBlockedProjectRoot(root)`.
pub(crate) fn is_blocked_project_root(root: &str) -> bool {
    let home = home_dir();
    let blocked = [
        home.clone(),
        dirname(&home),
        "/".into(),
        "/tmp".into(),
        "/private".into(),
        "/private/tmp".into(),
        "/private/var".into(),
        "/var".into(),
        "/usr".into(),
        "/opt".into(),
        "/etc".into(),
        "/System".into(),
        "/Library".into(),
        "/Applications".into(),
    ];
    let root = resolve(root);
    blocked.iter().any(|b| resolve(b) == root)
}

/// `logBlockedAttempt(reason, attempted, extra)`: 1 JSON line in
/// `~/.gmax/logs/blocked-add.log`; a failure is ignored.
fn log_blocked_attempt(reason: &str, attempted: &str, extra: Option<(&str, Value)>) {
    let dir = crate::walk::node_path::join(&home_dir(), ".gmax/logs");
    let env = |k: &str| std::env::var(k).map(Value::String).unwrap_or(Value::Null);
    let mut entry = Map::new();
    entry.insert("ts".into(), json!(crate::generation::registry::iso_now()));
    entry.insert("reason".into(), json!(reason));
    entry.insert("attempted".into(), json!(attempted));
    entry.insert("cwd".into(), json!(cwd()));
    entry.insert("pid".into(), json!(std::process::id()));
    entry.insert("ppid".into(), json!(crate::sys::process::parent_pid()));
    entry.insert("argv".into(), json!(std::env::args().collect::<Vec<_>>()));
    entry.insert("env_claude_session".into(), env("CLAUDE_SESSION_ID"));
    entry.insert("env_claude_project_dir".into(), env("CLAUDE_PROJECT_DIR"));
    if let Some((k, v)) = extra {
        entry.insert(k.into(), v);
    }
    let _ = std::fs::create_dir_all(&dir);
    let line = format!("{}\n", Value::Object(entry));
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::walk::node_path::join(&dir, "blocked-add.log")) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// `ensureDaemonRunning()` would answer false without trying a start, so
/// Node would write in-process.
pub fn daemon_unavailable() -> bool {
    ipc::gemma2_profile()
        || (!ipc::is_running(None) && (ipc::autostart_disabled_reason().is_some() || daemon_bypassed() || store_write_denied_notice().is_some()))
}

fn root_of(e: &RawEntry) -> &str {
    e.get("root").and_then(Value::as_str).unwrap_or("")
}

fn with_slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

/// `createMarker(projectRoot)`.
fn create_marker(root: &str) -> Result<(), String> {
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(&json!({"version": 1, "addedAt": crate::generation::registry::iso_now()})).unwrap_or_default()
    );
    let file = crate::walk::node_path::join(root, ".gmax.json");
    std::fs::write(&file, body).map_err(|e| super::node_fs_error(&e, "open", &file, None))
}

/// The entry `add` registers, in Node's key order.
fn entry(root: &str, name: &str, config: &Map<String, Value>, status: &str) -> RawEntry {
    let mut e = Map::new();
    e.insert("root".into(), json!(root));
    e.insert("name".into(), json!(name));
    for k in ["vectorDim", "modelTier", "embedMode"] {
        if let Some(v) = config.get(k) {
            e.insert(k.into(), v.clone());
        }
    }
    e.insert("lastIndexed".into(), json!(""));
    e.insert("chunkCount".into(), json!(0));
    e.insert("status".into(), json!(status));
    e
}

/// `readGlobalConfig()` with its `embedMode` default.
fn global_config() -> Map<String, Value> {
    let mut config = crate::generation::config::read_global_config(&global_root());
    let falsy = match config.get("embedMode") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        _ => false,
    };
    if falsy {
        config.insert("embedMode".into(), json!("cpu"));
    }
    config
}

pub fn run(inv: &Invocation) -> i32 {
    match add(inv) {
        Ok(code) => code,
        Err(message) => {
            error(&format!("Failed to add project: {}", format_cli_error_guidance(&message)));
            1
        }
    }
}

fn add(inv: &Invocation) -> Result<i32, String> {
    store_mutation_check()?;
    let target = match opt_arg(inv, 0).filter(|d| !d.is_empty()) {
        Some(dir) => crate::paths::resolve(&cwd(), dir),
        None => cwd(),
    };
    let root = find_project_root(&target);
    if crate::walk::private::blocked(&target) || crate::walk::private::blocked(&root) {
        return Err(crate::walk::private::REFUSAL.into());
    }
    let name = basename(&root);

    if is_blocked_project_root(&root) {
        log_blocked_attempt("blocked_root", &root, None);
        error(&format!(
            "Refusing to add {root}: this path is blocked from indexing.\n(Blocked: {BLOCKED_ROOTS_DESCRIPTION}.)\nPick a specific project subdirectory instead.\nDiagnostic logged to ~/.gmax/logs/blocked-add.log (cwd={} ppid={}).",
            cwd(),
            crate::sys::process::parent_pid()
        ));
        return Ok(1);
    }
    if is_git_worktree_root(&root) {
        log_blocked_attempt("git_worktree", &root, None);
        error(&format!("Refusing to add {root}: {WORKTREE_REFUSAL}"));
        return Ok(1);
    }

    let registry = load_raw(&global_root()).map_err(|e| e.to_string())?;
    if let Some(existing) = registry.iter().find(|e| root_of(e) == root) {
        let chunks = match existing.get("chunkCount") {
            None | Some(Value::Null) => "0".to_string(),
            v => js_str(v),
        };
        log(&format!("{name} is already added ({chunks} chunks)."));
        log("Run `gmax index` to re-index, or `gmax index --reset` for a full rebuild.");
        return Ok(0);
    }
    let resolved = with_slash(&root);
    if let Some(parent) = registry.iter().find(|e| root_of(e) != root && resolved.starts_with(&with_slash(root_of(e)))) {
        log(&format!("Already covered by {} ({}).", basename(root_of(parent)), root_of(parent)));
        log("Use `gmax status` to see indexed projects.");
        return Ok(0);
    }
    let children: Vec<&RawEntry> = registry.iter().filter(|e| root_of(e) != root && root_of(e).starts_with(&resolved)).collect();
    if children.iter().any(|e| crate::walk::private::blocked(root_of(e))) {
        return Err(crate::walk::private::REFUSAL.into());
    }
    if children.iter().any(|e| e.get("status").and_then(Value::as_str) == Some("registered")) {
        error("Cannot absorb a project registered without indexing. Index or remove it explicitly first.");
        return Ok(1);
    }
    if !children.is_empty() && !flag(inv, "force") {
        let listed: Vec<Value> = children.iter().map(|c| json!({"name": c.get("name"), "root": c.get("root")})).collect();
        log_blocked_attempt("would_absorb_children", &root, Some(("children", Value::Array(listed))));
        let lines: Vec<String> = children.iter().map(|c| format!("  - {} ({})", js_str(c.get("name")), js_str(c.get("root")))).collect();
        error(&format!(
            "Refusing to add {root}: would absorb {} existing project(s):\n{}\nRe-run with --force to proceed (this will REMOVE the listed projects and their indexed data).\nDiagnostic logged to ~/.gmax/logs/blocked-add.log (cwd={} ppid={}).",
            children.len(),
            lines.join("\n"),
            cwd(),
            crate::sys::process::parent_pid()
        ));
        return Ok(1);
    }

    let index = inv.opts.get("index") != Some(&Value::Bool(false));
    if index && let Some(missing) = super::index_local::onnx_runtime_missing() {
        error(&missing);
        return Ok(1);
    }
    if index && daemon_unavailable() && !super::no_daemon::indexes_in_process() {
        return Ok(super::no_daemon::refusal("add"));
    }

    if !children.is_empty() {
        let names: Vec<String> = children.iter().map(|c| js_str(c.get("name"))).collect();
        log(&format!("Absorbing {} sub-project(s): {}", children.len(), names.join(", ")));
        let daemon_up = ipc::ensure_daemon_running()?;
        for child in &children {
            let child_root = root_of(child).to_string();
            if daemon_up {
                ipc::send_streaming(&json!({"cmd": "remove", "root": child_root}), |_| {}, None)?;
            } else {
                let paths = ensure_project_paths(&child_root);
                let prefix = with_slash(&child_root);
                local_store_write(&paths.lancedb_dir, async |table| table.delete_paths_with_prefix(&prefix).await)?;
                let meta = crate::index::cli::open_meta(&crate::walk::node_path::join(&paths.cache_dir, "meta.lmdb")).map_err(|e| e.to_string())?;
                for key in meta.keys_with_prefix(&prefix).map_err(|e| e.to_string())? {
                    meta.delete(&key).map_err(|e| e.to_string())?;
                }
            }
            remove_project(&global_root(), &child_root).map_err(|e| e.to_string())?;
        }
    }

    create_marker(&root)?;
    let config = global_config();
    let status = if index { "pending" } else { "registered" };
    register_project(&global_root(), &entry(&root, &name, &config, status)).map_err(|e| e.to_string())?;
    if !index {
        log(&format!("Registered {name}. Run `gmax index` when ready to index."));
        return Ok(0);
    }
    super::download::ensure_setup()?;
    super::download::ensure_grammars()?;

    let spinner = Spinner::new();
    let mut progress = Progress::new(&root);
    let failed_entry = entry(&root, &name, &config, "error");
    let pending_entry = entry(&root, &name, &config, "pending");

    if ipc::ensure_daemon_running()? {
        let done = ipc::send_streaming(&json!({"cmd": "add", "root": root}), |msg| progress.message(msg), None).and_then(|done| {
            if done.get("ok") == Some(&Value::Bool(true)) {
                Ok(done)
            } else {
                Err(done.get("error").and_then(Value::as_str).unwrap_or("daemon add failed").to_string())
            }
        });
        let done = done.inspect_err(|_| spinner.fail(&format!("Failed to index {name}")))?;
        let count = |k: &str| match done.get(k) {
            None | Some(Value::Null) => "0".to_string(),
            v => js_str(v),
        };
        if done.get("degraded") == Some(&Value::Bool(true)) {
            register_project(&global_root(), &pending_entry).map_err(|e| e.to_string())?;
            spinner.warn(&format!("Added {name}, but indexing is incomplete ({} scan errors, {} failed)", count("scanErrors"), count("failedFiles")));
            return Ok(1);
        }
        let failed = done.get("failedFiles").and_then(Value::as_f64).unwrap_or(0.0);
        let suffix = if failed > 0.0 { format!(" · {} failed", js_number(failed)) } else { String::new() };
        spinner.succeed(&format!("Added {name} ({} files, {} chunks{suffix})", js_str(done.get("total")), js_str(done.get("indexed"))));
        return Ok(0);
    }

    // Node's direct mode: no daemon may be started, or it did not come up.
    if let Some(notice) = super::no_daemon::notice() {
        log(&notice);
    }
    let mut code = 0;
    let synced = local_sync(&root, false, false, None, std::sync::Arc::new(std::sync::Mutex::new(progress))).and_then(|synced| {
        if !synced.result.degraded {
            stamp(&root, &name, &synced, crate::generation::CHUNKER_VERSION as f64)?;
        }
        Ok(synced)
    });
    match synced {
        Ok(s) if s.result.degraded => {
            register_project(&global_root(), &pending_entry).map_err(|e| e.to_string())?;
            spinner.warn(&format!("Added {name}, but indexing is incomplete ({} scan errors, {} failed)", s.result.scan_errors, s.result.failed_files));
            code = 1;
        }
        Ok(s) => {
            let suffix = if s.result.failed_files > 0 { format!(" · {} failed", s.result.failed_files) } else { String::new() };
            spinner.succeed(&format!("Added {name} ({} files, {} chunks{suffix})", s.result.processed, s.result.indexed));
        }
        Err(e) => {
            if e.downcast_ref::<RegistryConflict>().is_none() {
                register_project(&global_root(), &failed_entry).map_err(|e| e.to_string())?;
            }
            spinner.fail(&format!("Failed to index {name}"));
            return Err(e.to_string());
        }
    }
    match launch_watcher(&root) {
        Launch::Started(pid) => log(&format!("Watcher started (PID: {})", js_number(pid))),
        Launch::SpawnFailed(message) => warn(&format!("[add] {message}")),
        Launch::Other => {}
    }
    Ok(code)
}

pub enum Launch {
    Started(f64),
    SpawnFailed(String),
    Other,
}

/// `launchWatcher(projectRoot)` with no lease: a live watcher is reused, the
/// daemon is asked to watch (and started once when nothing answers), and a
/// daemon that cannot start leaves a per-project `gmax watch --path -b`.
pub fn launch_watcher(root: &str) -> Launch {
    if crate::walk::private::blocked(root)
        || !matches!(crate::generation::registry::get_project(&global_root(), root), Ok(Some(p)) if p.status.as_deref() != Some("registered"))
    {
        return Launch::Other;
    }
    if let Some(w) = watcher_for_project(root).or_else(|| watcher_covering(root))
        && is_process_running(w.pid)
    {
        return Launch::Started(w.pid);
    }
    let cmd = json!({"cmd": "watch", "root": root});
    let pid_of = |resp: &Value| (resp.get("ok") == Some(&Value::Bool(true))).then(|| resp.get("pid").and_then(Value::as_f64)).flatten();
    let resp = ipc::send(&cmd, None);
    if let Some(pid) = pid_of(&resp) {
        return Launch::Started(pid);
    }
    if daemon_bypassed() || ipc::autostart_disabled_reason().is_some() {
        return Launch::Other;
    }
    if let Some(denied) = store_write_denied_notice() {
        crate::cli::store_access::warn_store_write_denied_once(&denied);
        return Launch::Other;
    }
    let err = resp.get("error").and_then(Value::as_str).unwrap_or("");
    if err != "ENOENT" && err != "ECONNREFUSED" {
        return Launch::Other;
    }
    match ipc::spawn_daemon() {
        Err(_) => return Launch::Other,
        Ok(Some(_)) => {
            for _ in 0..25 {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if let Some(pid) = pid_of(&ipc::send(&cmd, None)) {
                    return Launch::Started(pid);
                }
            }
            return Launch::Other;
        }
        Ok(None) => {}
    }
    let Ok(exe) = std::env::current_exe() else { return Launch::SpawnFailed(format!("Spawn returned no PID for {root}")) };
    let mut cmd = crate::sys::process::gmax_cli(exe);
    cmd.args(["watch", "--path", root, "-b"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    crate::sys::process::detach_group(&mut cmd);
    match cmd.spawn() {
        Ok(child) => Launch::Started(crate::sys::process::reap(child) as f64),
        Err(e) => Launch::SpawnFailed(e.to_string()),
    }
}

/// `getWatcherCoveringPath(root)`: a live watcher whose root contains it.
pub fn watcher_covering(root: &str) -> Option<super::procs::Watcher> {
    super::procs::list_watchers()
        .into_iter()
        .find(|w| w.alive() && (root == w.key || root.starts_with(&with_slash(&w.key))))
        .map(|w| super::procs::Watcher { pid: w.pid().unwrap_or(0.0) })
}
