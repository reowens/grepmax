//! What `tool()` in `src/commands/mcp.ts` puts around every index-reading
//! tool: the store context (`store-context.ts`), progress stages
//! (`mcpOperation`), the MCP read fallbacks, the watch lease
//! (`ensureWatcher`) and the query log (`logQuery`).

use crate::cli::read::common::daemon_readable;
use crate::cli::home::{global_root, shared_root};
use crate::cli::store_access::{self, Failure, StoreRead, js_string};
use crate::cli::{ipc, out};
use crate::generation::registry::{self, ProjectEntry, RawEntry};
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::path::Path;
use std::sync::Mutex;

/// A registry entry: its JSON object and its parsed form.
#[derive(Clone)]
pub struct Project {
    pub raw: RawEntry,
    pub entry: ProjectEntry,
}

impl Project {
    pub fn root(&self) -> &str {
        &self.entry.root
    }

    pub fn name(&self) -> &str {
        &self.entry.name
    }
}

/// `listProjects(home)`.
pub fn list_projects(home: &Path) -> Result<Vec<Project>, String> {
    let raw = registry::load_raw(home).map_err(|e| e.to_string())?;
    Ok(raw
        .into_iter()
        .filter_map(|raw| Some(Project { entry: registry::project_entry(&Value::Object(raw.clone()))?, raw }))
        .collect())
}

/// One request's progress stages: `mcpOperation`'s notification, sent when
/// the call carried `_meta.progressToken`.
pub struct Exec {
    token: Option<Value>,
    stages: Cell<u64>,
}

impl Exec {
    pub fn new(token: Option<Value>) -> Exec {
        Exec { token, stages: Cell::new(0) }
    }

    pub fn stage(&self, message: &str) {
        if let Some(token) = &self.token {
            let progress = self.stages.get() + 1;
            self.stages.set(progress);
            super::rpc::write(&json!({"jsonrpc": "2.0", "method": "notifications/progress",
                "params": {"progressToken": token, "progress": progress, "message": message}}));
        }
    }
}

// ---------- stores.ts ----------

struct StoreEntry {
    prefix: String,
    home: String,
}

fn read_stores() -> Vec<StoreEntry> {
    let Ok(raw) = std::fs::read_to_string(shared_root().join("stores.json")) else { return vec![] };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return vec![] };
    v.get("stores")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| Some(StoreEntry { prefix: s.get("prefix")?.as_str()?.into(), home: s.get("home")?.as_str()?.into() }))
                .collect()
        })
        .unwrap_or_default()
}

fn volume_of(p: &str) -> Option<String> {
    let r = node_path::resolve(p);
    let parts: Vec<&str> = r.split('/').collect();
    (parts.get(1) == Some(&"Volumes") && parts.get(2).is_some_and(|s| !s.is_empty())).then(|| format!("/Volumes/{}", parts[2]))
}

enum Match {
    Primary,
    Store(StoreEntry),
    Offline(StoreEntry, String),
}

/// `matchStore(target)`.
fn match_store(target: &str) -> Match {
    use crate::daemon::commands::documents::contract::{candidates, within};
    let mut stores = read_stores();
    if stores.is_empty() {
        return Match::Primary;
    }
    stores.sort_by_key(|s| std::cmp::Reverse(node_path::resolve(&s.prefix).encode_utf16().count()));
    for cand in candidates(target) {
        if let Some(i) = stores.iter().position(|s| within(&cand, &node_path::resolve(&s.prefix))) {
            let store = stores.swap_remove(i);
            if let Some(v) = volume_of(&store.home).or_else(|| volume_of(&store.prefix))
                && !Path::new(&v).exists()
            {
                return Match::Offline(store, v);
            }
            return Match::Store(store);
        }
    }
    Match::Primary
}

pub struct Inventory {
    pub home: String,
    pub state: &'static str,
    pub projects: Vec<Project>,
    pub error: Option<String>,
}

/// `storeInventory()`: metadata only, an offline store is never opened.
pub fn store_inventory() -> Vec<Inventory> {
    let mut homes: Vec<Inventory> = vec![];
    for store in read_stores() {
        let home = node_path::resolve(&store.home);
        if homes.iter().any(|h| h.home == home) {
            continue;
        }
        let volume = volume_of(&home).or_else(|| volume_of(&store.prefix));
        let mut item = Inventory { home: home.clone(), state: "mounted", projects: vec![], error: None };
        if volume.is_some_and(|v| !Path::new(&v).exists()) {
            item.state = "offline";
        } else if !Path::new(&home).exists() {
            item.state = "uninitialized";
        } else {
            match list_projects(Path::new(&home)) {
                Ok(p) => item.projects = p,
                Err(e) => {
                    item.state = "error";
                    item.error = Some(format!("Error: {e}"));
                }
            }
        }
        homes.push(item);
    }
    homes
}

/// `StoreContext`: the store a call reads, chosen by its target root.
pub struct StoreCtx {
    pub home: String,
    pub root: String,
    pub secondary: bool,
    pub projects: Vec<Project>,
    pub config: Map<String, Value>,
    pub lancedb_dir: String,
}

/// `withStoreContext(root, ...)`'s context; `Err` is what it throws.
pub fn store_context(root: &str) -> Result<StoreCtx, String> {
    let (home, secondary) = match match_store(root) {
        Match::Offline(store, volume) => {
            return Err(format!(
                "gmax: this project's index lives on {volume}, which is not mounted (store {}). Connect the drive and run the command again.",
                store.home
            ));
        }
        Match::Store(store) => (node_path::resolve(&store.home), true),
        Match::Primary => (global_root().to_string_lossy().into_owned(), std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1")),
    };
    let projects = list_projects(Path::new(&home))?;
    let config = crate::generation::config::read_global_config(Path::new(&home));
    let lancedb_dir = node_path::join(&home, "lancedb");
    Ok(StoreCtx { home, root: root.to_string(), secondary, projects, config, lancedb_dir })
}

fn physical(p: &str) -> String {
    std::fs::canonicalize(p).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| node_path::resolve(p))
}

/// `resolveMcpProject(requested, currentRoot, projects)`.
pub fn resolve_mcp_project<'a>(requested: Option<&Value>, current_root: &str, projects: &'a [Project]) -> Option<&'a Project> {
    if let Some(Value::String(r)) = requested
        && !crate::rank::js_trim(r).is_empty()
    {
        let value = crate::rank::js_trim(r);
        let by_name: Vec<&Project> = projects.iter().filter(|p| p.name() == value).collect();
        match by_name.len() {
            1 => return Some(by_name[0]),
            0 => {}
            _ => return None,
        }
        let resolved = physical(&node_path::resolve(value));
        return projects.iter().find(|p| physical(p.root()) == resolved);
    }
    let current = physical(&node_path::resolve(current_root));
    if let Some(exact) = projects.iter().find(|p| physical(p.root()) == current) {
        return Some(exact);
    }
    let mut covering: Vec<&Project> = projects.iter().filter(|p| node_path::is_path_within(&physical(p.root()), &current)).collect();
    covering.sort_by_key(|p| std::cmp::Reverse(p.root().encode_utf16().count()));
    covering.first().copied()
}

// ---------- store reads ----------

/// `isMcpSessionFallback`: the two session-readiness answers MCP reads
/// through its own store for.
fn session_fallback(error: Option<&Value>) -> bool {
    let m = error.map(js_string).unwrap_or_default().to_lowercase();
    m.contains("project not watched") || m.contains("daemon not ready")
}

/// `readStore(name, ...)`: `withStoreRead` with `MCP_STORE_FALLBACK`.
pub fn read_store<T>(
    ctx: &StoreCtx,
    name: &str,
    daemon: &mut dyn FnMut() -> Value,
    in_process: &mut dyn FnMut() -> Result<T, Failure>,
    render: &mut dyn FnMut(Value) -> Result<T, Failure>,
    daemon_error_message: Option<&dyn Fn(&Value) -> String>,
) -> Result<T, Failure> {
    store_access::with_store_read(
        name,
        StoreRead {
            daemon,
            in_process,
            render,
            fallback_on_oversize: true,
            extra_fallback: Some(&session_fallback),
            daemon_error_message,
            skip_daemon: ctx.secondary,
        },
    )
}

/// `sendMcpCommand(cmd, {timeoutMs})`.
pub fn send_mcp_command(exec: &Exec, cmd: &Value, timeout_ms: u64) -> Value {
    exec.stage(&format!("Daemon: {}", js_string(&cmd["cmd"])));
    ipc::send(cmd, Some(timeout_ms))
}

/// A read verb run against the store this process opens for the call, as
/// Node's `inProcess` runs the same `run*` handler.
pub fn verb_in_process(lancedb_dir: &str, verb: &str, payload: &Map<String, Value>) -> Result<Value, Failure> {
    let resp = crate::cli::project::with_local_store(lancedb_dir, async |store| {
        let ctx = crate::verbs::Ctx { store, home: None };
        Ok(crate::verbs::dispatch(&ctx, verb, payload).await.unwrap_or(Value::Null))
    })?;
    if resp.get("ok") == Some(&Value::Bool(true)) {
        Ok(resp)
    } else {
        Err(Failure::Error(resp.get("error").and_then(Value::as_str).unwrap_or("Unknown error").to_string()))
    }
}

/// `localStore(fn)`: the verb over the selected store, opened for this call.
pub fn local_store(exec: &Exec, ctx: &StoreCtx, verb: &str, payload: &Map<String, Value>) -> Result<Value, Failure> {
    exec.stage("Reading selected local store");
    verb_in_process(&ctx.lancedb_dir, verb, payload)
}

/// `graphVerb(verb, {projectRoot, scope, payload})` over the whole project
/// (`projectScope(root)`), with MCP's fallbacks.
pub fn graph_verb(exec: &Exec, ctx: &StoreCtx, verb: &str, root: &str, payload: Map<String, Value>) -> Result<Value, Failure> {
    exec.stage(&format!("Reading {verb}"));
    let mut wire = Map::new();
    wire.insert("projectRoot".into(), json!(root));
    wire.insert("inPrefixes".into(), json!([]));
    wire.insert("excludePrefixes".into(), json!([]));
    wire.extend(payload);
    let skip = !daemon_readable(root)? || ctx.secondary;
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!(verb));
    cmd.extend(wire.clone());
    let cmd = Value::Object(cmd);
    store_access::with_store_read(
        verb,
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || local_store(exec, ctx, verb, &wire),
            render: &mut Ok,
            fallback_on_oversize: true,
            extra_fallback: Some(&session_fallback),
            daemon_error_message: None,
            skip_daemon: skip,
        },
    )
}

/// `resolveScope({projectRoot: root})` on the wire: `scopeToWire`.
pub fn project_scope_wire(root: &str) -> Value {
    let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
    json!({"pathPrefix": prefix, "inPrefixes": [], "excludePrefixes": []})
}

// ---------- ensureWatcher ----------

const WATCH_LEASE_RENEW_MS: u64 = 5 * 60 * 1000;
const WATCH_LEASE_TTL_MS: u64 = 3 * WATCH_LEASE_RENEW_MS;
static WATCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `ensureWatcher(root)`: take or renew this server's watch lease
/// (`mcp:<pid>`) on the root, in the background as Node's `void` call does.
pub fn ensure_watcher(ctx: &StoreCtx, root: Option<&str>) {
    let watch_root = match root {
        Some(r) => Some(r.to_string()),
        None => resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string()),
    };
    let Some(watch_root) = watch_root else { return };
    if ctx.secondary || !matches!(match_store(&watch_root), Match::Primary) {
        return;
    }
    std::thread::spawn(move || watch(&watch_root));
}

fn watch(root: &str) {
    let Some((pid, reused)) = launch_watcher(root) else { return };
    let mut watched = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    if !watched.iter().any(|r| r == root) {
        watched.push(root.to_string());
    }
    drop(watched);
    // One renewal timer for the whole process, renewing only roots read.
    static TIMER: std::sync::Once = std::sync::Once::new();
    TIMER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(WATCH_LEASE_RENEW_MS));
                let roots = WATCHED.lock().unwrap_or_else(|e| e.into_inner()).clone();
                for r in roots {
                    launch_watcher(&r);
                }
            }
        });
    });
    if !reused {
        out::stderr(&format!("[LOG] [MCP] Started background watcher for {root} (PID: {pid})\n"));
    }
}

/// `launchWatcher(root, lease)` for a lease holder: `Some((pid, reused))`
/// when the daemon accepted the watch.
fn launch_watcher(root: &str) -> Option<(i64, bool)> {
    let registered = crate::cli::project::list_projects().ok()?.iter().any(|p| p.root == root);
    if !registered {
        return None;
    }
    let pid = std::process::id();
    let cmd = json!({"cmd": "watch", "root": root, "holder": format!("mcp:{pid}"), "pid": pid, "ttlMs": WATCH_LEASE_TTL_MS});
    let resp = ipc::send(&cmd, None);
    if resp.get("ok") == Some(&Value::Bool(true))
        && let Some(p) = resp.get("pid").and_then(Value::as_f64)
    {
        return Some((p as i64, true));
    }
    if store_access::daemon_bypassed() || ipc::autostart_disabled_reason().is_some() {
        return None;
    }
    if let Some(notice) = store_access::store_write_denied_notice() {
        store_access::warn_store_write_denied_once(&notice);
        return None;
    }
    let error = resp.get("error").and_then(Value::as_str);
    if !matches!(error, Some("ENOENT" | "ECONNREFUSED")) {
        return None;
    }
    ipc::spawn_daemon().ok()??;
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let retry = ipc::send(&cmd, None);
        if retry.get("ok") == Some(&Value::Bool(true))
            && let Some(p) = retry.get("pid").and_then(Value::as_f64)
        {
            return Some((p as i64, false));
        }
    }
    None
}

// ---------- query-log.ts ----------

/// `mcpLogQuery(name, args)` for the ported tools.
fn log_query_text(args: &Map<String, Value>) -> String {
    for key in ["query", "symbol", "target"] {
        match args.get(key) {
            None | Some(Value::Null) => continue,
            Some(v) => {
                let s = js_string(v);
                return if s.is_empty() { String::new() } else { s };
            }
        }
    }
    String::new()
}

/// `logToolCall` -> `logQuery`: one line in `logs/queries.jsonl` when the
/// global config turns `queryLog` on; best effort.
pub fn log_tool_call(name: &str, args: &Map<String, Value>, start: std::time::Instant, result: &Value, root: &str) {
    let config = crate::generation::config::read_global_config(&global_root());
    if !crate::cli::footer::truthy(config.get("queryLog")) {
        return;
    }
    let text = result["content"][0]["text"].as_str().unwrap_or("");
    let lines = text.split('\n').filter(|l| !crate::rank::js_trim(l).is_empty()).count();
    let mut entry = Map::new();
    entry.insert("ts".into(), json!(registry::iso_now()));
    entry.insert("source".into(), json!("mcp"));
    entry.insert("tool".into(), json!(name));
    entry.insert("query".into(), json!(log_query_text(args)));
    entry.insert("project".into(), json!(root));
    entry.insert("results".into(), json!(lines));
    entry.insert("ms".into(), json!(start.elapsed().as_millis() as u64));
    if result.get("isError") == Some(&Value::Bool(true)) {
        let units: Vec<u16> = text.encode_utf16().take(200).collect();
        entry.insert("error".into(), json!(String::from_utf16_lossy(&units)));
    }
    let logs = global_root().join("logs");
    let _ = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&logs)?;
        let file = logs.join("queries.jsonl");
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
            let _ = std::fs::rename(&file, logs.join("queries.jsonl.prev"));
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
        f.write_all(format!("{}\n", out::json_stringify(&Value::Object(entry))).as_bytes())
    })();
}
