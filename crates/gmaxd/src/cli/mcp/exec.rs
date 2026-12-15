//! What `tool()` in `src/commands/mcp.ts` puts around every index-reading
//! tool: the store context (`store-context.ts`), progress stages
//! (`mcpOperation`), the MCP read fallbacks, the watch lease
//! (`ensureWatcher`) and the query log (`logQuery`).

use crate::cli::read::common::{daemon_readable, store_verb};
use crate::cli::home::{global_root, shared_root};
use crate::cli::store_access::{self, Failure, StoreRead, js_string};
use crate::cli::{ipc, out};
use crate::generation::registry::{self, ProjectEntry, RawEntry};
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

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

/// A request's `AbortController` (`Protocol._oncancel`,
/// `core-internal/src/shared/protocol.ts`): aborted by its
/// `notifications/cancelled`, with that notification's `reason`.
#[derive(Default)]
pub struct Signal {
    pub aborted: AtomicBool,
    reason: OnceLock<Option<String>>,
}

impl Signal {
    /// `controller.abort(params.reason)`; a second cancel changes nothing.
    pub fn abort(&self, reason: Option<&Value>) {
        if self.reason.set(reason.and_then(Value::as_str).map(String::from)).is_ok() {
            self.aborted.store(true, Ordering::SeqCst);
        }
    }

    /// `signal.throwIfAborted()`, as `toolError` prints what it throws: the
    /// reason, or the `AbortError` an abort without one raises.
    pub fn check(&self) -> Result<(), String> {
        if !self.aborted.load(Ordering::SeqCst) {
            return Ok(());
        }
        Err(self.reason.get().cloned().flatten().unwrap_or_else(|| "This operation was aborted".into()))
    }
}

thread_local! {
    /// `executions`' store (`src/lib/utils/mcp-execution.ts`): the signal of
    /// the call this thread is running.
    static SIGNAL: RefCell<Option<Arc<Signal>>> = const { RefCell::new(None) };
}

/// `checkMcpCancellation()`; outside a call there is nothing to check.
pub fn check_cancellation() -> Result<(), Failure> {
    SIGNAL.with_borrow(|s| s.as_ref().map_or(Ok(()), |s| s.check().map_err(Failure::Error)))
}

/// `sendDaemonCommand(cmd, {timeoutMs, signal: mcpSignal()})`: a cancel
/// closes the socket and answers `aborted`, and after one nothing is sent.
pub fn send(cmd: &Value, timeout_ms: Option<u64>) -> Value {
    match SIGNAL.with_borrow(Option::clone) {
        Some(signal) => ipc::send_until(cmd, timeout_ms, Some(&|| signal.aborted.load(Ordering::SeqCst))),
        None => ipc::send(cmd, timeout_ms),
    }
}

/// One request's execution (`withMcpExecution`): its signal is this
/// thread's until it is dropped, and its progress stages are
/// `mcpOperation`'s notification, sent when the call carried
/// `_meta.progressToken` and was not cancelled
/// (`execution.request.signal.aborted`).
pub struct Exec {
    token: Option<Value>,
    stages: Cell<u64>,
    signal: Arc<Signal>,
}

impl Exec {
    pub fn new(token: Option<Value>, signal: Arc<Signal>) -> Exec {
        SIGNAL.set(Some(signal.clone()));
        Exec { token, stages: Cell::new(0), signal }
    }

    pub fn stage(&self, message: &str) {
        if let Some(token) = &self.token {
            let progress = self.stages.get() + 1;
            self.stages.set(progress);
            super::rpc::write_unless(
                &json!({"jsonrpc": "2.0", "method": "notifications/progress",
                    "params": {"progressToken": token, "progress": progress, "message": message}}),
                &self.signal.aborted,
            );
        }
    }

    /// `checkMcpCancellation()` for this call.
    pub fn check(&self) -> Result<(), String> {
        self.signal.check()
    }
}

impl Drop for Exec {
    fn drop(&mut self) {
        SIGNAL.set(None);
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
    node_path::realpath(p).unwrap_or_else(|_| node_path::resolve(p))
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
    let read = StoreRead {
        daemon,
        in_process,
        render,
        fallback_on_oversize: true,
        extra_fallback: Some(&session_fallback),
        daemon_error_message,
        skip_daemon: ctx.secondary,
    };
    with_signal(name, read)
}

/// `withStoreRead(name, {signal: mcpSignal(), ...})`: it throws the cancel
/// before the read, after the daemon answers and around the in-process read.
fn with_signal<T>(name: &str, read: StoreRead<T>) -> Result<T, Failure> {
    check_cancellation()?;
    let StoreRead { daemon, in_process, render, fallback_on_oversize, extra_fallback, daemon_error_message, skip_daemon } = read;
    let mut in_process = || {
        check_cancellation()?;
        let r = in_process()?;
        check_cancellation().map(|()| r)
    };
    let mut render = |resp| check_cancellation().and_then(|()| render(resp));
    let read = StoreRead {
        daemon,
        in_process: &mut in_process,
        render: &mut render,
        fallback_on_oversize,
        extra_fallback,
        daemon_error_message,
        skip_daemon,
    };
    let result = store_access::with_store_read(name, read);
    check_cancellation()?;
    result
}

/// `sendMcpCommand(cmd, {timeoutMs})`.
pub fn send_mcp_command(exec: &Exec, cmd: &Value, timeout_ms: u64) -> Value {
    exec.stage(&format!("Daemon: {}", js_string(&cmd["cmd"])));
    send(cmd, Some(timeout_ms))
}

/// `work` until it ends or this call is cancelled, whichever comes first:
/// the model tools hand `mcpSignal()` to the `openai` client, whose abort
/// drops the request in flight. `Err` carries the cancel's reason.
pub async fn cancellable<F: std::future::Future>(exec: &Exec, work: F) -> Result<F::Output, Failure> {
    let cancelled = async {
        loop {
            if let Err(reason) = exec.check() {
                return reason;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        biased;
        reason = cancelled => Err(Failure::Error(reason)),
        out = work => Ok(out),
    }
}

/// `searchStore`'s `inProcess` branch up to the embedder: the `Searcher`
/// embeds in a worker, which a quarantined host refuses before anything
/// loads, the refusal logged by each call's pool. `None` when nothing
/// refuses.
pub fn in_process_search_denied(exec: &Exec) -> Option<Failure> {
    exec.stage("Reading selected local store");
    let reason = crate::cli::ipc::daemon_start_denied_reason()?;
    let denied = format!("Worker spawn denied: {reason}");
    crate::cli::out::stderr(&format!("[pool] {denied}\n"));
    Some(Failure::Error(denied))
}

/// The refusal, after the tool's name, for an [`in_process_search`] that
/// answered `None`.
pub const NO_LOCAL_SEARCH: &str = "is not supported with no daemon for a custom embedding model, missing ONNX Runtime, or a fractional limit over 100; use a stock tier (gmax config --model-tier small), a whole-number limit, or start the daemon (gmax watch --daemon -b)";

/// `searchStore`'s `inProcess` branch: `localStore` and `new Searcher(
/// vectorDb, pool).search(query, limit, {rerank, projectRoot}, {}, root)`,
/// embedded in this process (`cli::embed_local`). A secondary store's pool
/// is its own (`new WorkerPool(storeConfig)`), spawned on each call; else
/// the process's shared pool. `None` when this process cannot embed as that
/// pool's worker would, which the caller refuses with [`NO_LOCAL_SEARCH`].
pub fn in_process_search(exec: &Exec, ctx: &StoreCtx, root: &str, query: &str, limit: f64, rerank: bool) -> Result<Option<Vec<Value>>, Failure> {
    let filters = json!({});
    let opts = crate::cli::embed_local::options(root, rerank);
    Ok(local_search(exec, ctx, query, limit, opts, Some(&filters), Some(root))?.map(|r| r.data))
}

/// `in_process_search` with the `Searcher.search` options, filters and
/// path prefix the caller chose: the whole response, warnings included.
pub fn local_search(
    exec: &Exec,
    ctx: &StoreCtx,
    query: &str,
    limit: f64,
    opts: crate::search::SearchOptions,
    filters: Option<&Value>,
    path_prefix: Option<&str>,
) -> Result<Option<crate::search::SearchResponse>, Failure> {
    use crate::cli::embed_local;
    check_cancellation()?;
    if let Some(denied) = in_process_search_denied(exec) {
        return Err(denied);
    }
    let config = if ctx.secondary { ctx.config.clone() } else { crate::generation::config::read_global_config(&global_root()) };
    let Some(limit) = crate::search::carried_limit(limit) else { return Ok(None) };
    // A missing table is created at the first lookup, at the vector size of
    // the store's config (`withLocalStore(dir, fn, storeConfig().vectorDim)`).
    let new_table = !embed_local::table_exists(&ctx.lancedb_dir);
    if !embed_local::could_embed_tier(&config) {
        return Ok(None);
    }
    // The process's embedder loads the global config's tier; a secondary
    // store on another tier gets a pool of its own on that store's tier.
    let other_tier = ctx.secondary
        && embed_local::configured_tier(&config).map(|t| t.id)
            != embed_local::configured_tier(&crate::generation::config::read_global_config(&global_root())).map(|t| t.id);
    // `Searcher.search` embeds the query before its first lookup takes the
    // store's lease, so a cancel during the embed ends the call there.
    let backend = embed_local::dense_backend(&config);
    let embedded = if other_tier { embed_query_on(exec, query, config.clone(), backend)? } else { embed_query(exec, query, ctx.secondary, backend)? };
    // `localStore` checks the cancel once the store is open, and the
    // `Searcher` stops on `mcpSignal()`.
    let search = async |store: &crate::store::Store| {
        if let Err(f) = check_cancellation() {
            return Ok(Err(f));
        }
        let search = crate::search::search_embedded(store, embedded, query, Some(limit), &opts, filters, path_prefix);
        match cancellable(exec, search).await {
            Err(f) => Ok(Err(f)),
            Ok(response) => Ok(Ok(Some(response?))),
        }
    };
    let searched: Result<Option<crate::search::SearchResponse>, Failure> = match new_table {
        true if ctx.secondary => with_new_table_at(&ctx.lancedb_dir, store_vector_dim(&ctx.config), search)?,
        true => with_new_table(&ctx.lancedb_dir, search)?,
        false => crate::cli::project::with_local_store(&ctx.lancedb_dir, search)?,
    };
    searched
}

/// `with_local_store` on a store with no table: its first lookup's
/// `ensureTable` creates it, then the work runs on the empty store.
fn with_new_table<T>(lancedb_dir: &str, f: impl AsyncFnOnce(&crate::store::Store) -> anyhow::Result<T>) -> Result<T, Failure> {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(anyhow::Error::from)?;
    let (store, mut lease) = rt.block_on(crate::cli::admin::review::open_on_first_lookup(lancedb_dir, 1))?;
    let result = rt.block_on(f(&store));
    let _ = lease.release();
    Ok(result?)
}

/// `new VectorDB(dir, storeConfig().vectorDim)`'s width for a secondary
/// store: its own config's, else the global config's (`readGlobalConfig()
/// .vectorDim`).
fn store_vector_dim(config: &Map<String, Value>) -> i32 {
    match config.get("vectorDim").and_then(Value::as_f64).filter(|d| d.fract() == 0.0 && *d > 0.0 && *d <= i32::MAX as f64) {
        Some(d) => d as i32,
        None => crate::cli::embed_local::table_dim(&crate::generation::config::read_global_config(&global_root())),
    }
}

/// [`with_new_table`] on a secondary store, whose table is made at `dim`.
fn with_new_table_at<T>(lancedb_dir: &str, dim: i32, f: impl AsyncFnOnce(&crate::store::Store) -> anyhow::Result<T>) -> Result<T, Failure> {
    use crate::lease::{Options, StoreLease};
    crate::cli::project::install_lance_log();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(anyhow::Error::from)?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax"))?;
    let opened = rt.block_on(async {
        let mut table = crate::write::table::WriteTable::connect(lancedb_dir).await?;
        if table.open_existing().await?.is_none() {
            crate::daemon::commands::indexing::fts::write_gate(std::path::Path::new(lancedb_dir))?;
            table.vector_dim = dim;
            table.ensure_table().await?;
        }
        crate::store::Store::open(lancedb_dir).await
    });
    let result = match opened {
        Ok(store) => rt.block_on(f(&store)),
        Err(e) => Err(e),
    };
    let _ = lease.release();
    Ok(result?)
}

/// `pool.encodeQuery(query, mcpSignal())`: a cancel rejects the wait at
/// once, while the encode runs on and writes its `[pool]` line when it ends.
fn embed_query(exec: &Exec, query: &str, own_pool: bool, backend: Option<crate::embed::mlx::Backend>) -> Result<crate::search::Embedded, Failure> {
    use std::sync::mpsc::channel;
    let (tx, rx) = channel();
    let text = query.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(crate::cli::embed_local::embed_query(&text, own_pool, backend.as_ref()));
    });
    await_embedding(exec, rx)
}

/// [`embed_query`] on a pool of its own built for `config`, a secondary
/// store on another tier (`embed_local::embed_query_for`).
fn embed_query_on(exec: &Exec, query: &str, config: Map<String, Value>, backend: Option<crate::embed::mlx::Backend>) -> Result<crate::search::Embedded, Failure> {
    let (tx, rx) = std::sync::mpsc::channel();
    let text = query.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(crate::cli::embed_local::embed_query_for(&config, &text, backend.as_ref()));
    });
    await_embedding(exec, rx)
}

/// The embedding from the thread that runs it, with cancels checked while
/// it runs.
fn await_embedding(exec: &Exec, rx: std::sync::mpsc::Receiver<anyhow::Result<crate::search::Embedded>>) -> Result<crate::search::Embedded, Failure> {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(20)) {
            Ok(embedded) => return Ok(embedded?),
            Err(RecvTimeoutError::Timeout) => exec.check().map_err(Failure::Error)?,
            Err(RecvTimeoutError::Disconnected) => return Err(Failure::Error("query embedding failed".into())),
        }
    }
}

/// `localStore(fn)`'s `mcpOperation("Reading selected local store", ...)`
/// up to its work (`src/lib/utils/mcp-execution.ts`): the cancel is checked
/// before the stage and after it, so a cancelled call never opens the store.
pub fn local_stage(exec: &Exec) -> Result<(), Failure> {
    check_cancellation()?;
    exec.stage("Reading selected local store");
    check_cancellation()
}

/// `localStore(fn)`: the verb over the selected store, opened for this call.
pub fn local_store(exec: &Exec, ctx: &StoreCtx, verb: &str, payload: &Map<String, Value>) -> Result<Value, Failure> {
    local_stage(exec)?;
    let r = store_verb(&ctx.lancedb_dir, verb, payload)?;
    check_cancellation().map(|()| r)
}

/// `graphVerb(verb, {projectRoot, scope, payload})` over the whole project
/// (`projectScope(root)`), with MCP's fallbacks.
pub fn graph_verb(exec: &Exec, ctx: &StoreCtx, verb: &str, root: &str, payload: Map<String, Value>) -> Result<Value, Failure> {
    exec.stage(&format!("Reading {verb}"));
    graph_read(exec, ctx, verb, root, payload)
}

/// `graph_verb` after its `Reading <verb>` stage, for callers that start
/// several verbs at once (`Promise.all`) and so announce them all first.
pub fn graph_read(exec: &Exec, ctx: &StoreCtx, verb: &str, root: &str, payload: Map<String, Value>) -> Result<Value, Failure> {
    graph_read_with(ctx, verb, root, payload, &|wire| local_store(exec, ctx, verb, wire))
}

/// A graph verb's in-process run over its wire payload.
pub type InProcess<'a> = dyn Fn(&Map<String, Value>) -> Result<Value, Failure> + 'a;

/// `graph_verb` with its own in-process run over the wire payload.
pub fn graph_verb_with(
    exec: &Exec,
    ctx: &StoreCtx,
    verb: &str,
    root: &str,
    payload: Map<String, Value>,
    in_process: &InProcess,
) -> Result<Value, Failure> {
    exec.stage(&format!("Reading {verb}"));
    graph_read_with(ctx, verb, root, payload, in_process)
}

fn graph_read_with(
    ctx: &StoreCtx,
    verb: &str,
    root: &str,
    payload: Map<String, Value>,
    in_process: &InProcess,
) -> Result<Value, Failure> {
    check_cancellation()?;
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
    with_signal(
        verb,
        StoreRead {
            daemon: &mut || send(&cmd, Some(60_000)),
            in_process: &mut || in_process(&wire),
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

/// `mcpLogQuery(name, args)`: the first of query, symbol and target that is
/// set (`??`) when its text is not empty, else surprising_connections' scope.
fn log_query_text(name: &str, args: &Map<String, Value>) -> String {
    let direct = ["query", "symbol", "target"].iter().find_map(|k| args.get(*k).filter(|v| !v.is_null()));
    if let Some(s) = direct.map(js_string).filter(|s| !s.is_empty()) {
        return s;
    }
    if name != "surprising_connections" {
        return String::new();
    }
    let part = |key: &str| match args.get(key) {
        Some(Value::String(v)) if !v.is_empty() => Some(format!("{key}={v}")),
        _ => None,
    };
    std::iter::once(Some(name.to_string())).chain(["root", "in", "exclude"].map(part)).flatten().collect::<Vec<_>>().join(" ")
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
    entry.insert("query".into(), json!(log_query_text(name, args)));
    entry.insert("project".into(), json!(root));
    entry.insert("results".into(), json!(lines));
    entry.insert("ms".into(), json!(start.elapsed().as_millis() as u64));
    if result.get("isError") == Some(&Value::Bool(true)) {
        let units = crate::cli::js_json::js_units(text);
        entry.insert("error".into(), json!(crate::cli::js_json::from_js_units(&units[..units.len().min(200)])));
    }
    // Node's `logQuery` is synchronous, so one call rotates and appends at a time.
    static LOG: Mutex<()> = Mutex::new(());
    let _log = LOG.lock().unwrap_or_else(|e| e.into_inner());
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
