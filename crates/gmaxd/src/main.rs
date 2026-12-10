//! gmaxd: the Rust daemon's read path (R6-1). `serve` opens a store copy
//! read-only and answers `search` and `search-v2` on its own Unix socket with
//! the Node daemon's request and answer shape (one JSON line each way).
//! `gate` replays a query set over that socket and compares the top results
//! with a baseline from `src/eval-search-baseline.ts`.

mod answer;
mod chunk;
mod daemon;
mod embed;
mod encode;
mod gate;
mod generation;
mod index;
mod lease;
mod maint;
mod markdown;
mod meta;
mod pagerank;
mod paths;
mod rank;
mod search;
mod seed;
mod serve_watch;
mod store;
mod verbs;
mod walk;
mod write;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const USAGE: &str = "usage:
  gmaxd serve --store <dir with chunks.lance> --socket <path> --project-root <root>...
              --models <models dir> --ort-lib <libonnxruntime.so>
              [--watch 1 --root <dir> --meta <meta.lmdb> [--generation-mark <mark>]]
  gmaxd gate --socket <path> --project-root <root> --queries <queries.json>
             --baseline-off <json> --baseline-on <json> --out <dir>
  gmaxd walk --root <dir>
  gmaxd lease --store <dir> --mode shared|exclusive [--timeout-ms <n>] [--hold-ms <n>] [--then upgrade|downgrade]
  gmaxd watch --root <dir>
  gmaxd index --root <dir> --store <dir> --models <models dir> --ort-lib <libonnxruntime.so> [--reset 1]
  gmaxd generation [--home <dir>] | --cases <jsonl>
  gmaxd registry --home <dir> --op <json>
  gmaxd doc-status-refresh --root <dir> --store <dir> --meta <meta.lmdb>
  gmaxd chunk --file <path> [--file <path>...]
  gmaxd embed --models <models dir> --ort-lib <libonnxruntime.so> (--texts <json array> | --file <path>...) [--queries <json array>]
  gmaxd maint --store <dir> --cleanup | --fts-refresh | --fts-check | --fts-status | --coverage
  gmaxd replay --store <dir> --states <jsonl> --models <models dir> --ort-lib <libonnxruntime.so> [--id-index 1]
  gmaxd meta dump|reencode|copy|apply|watch|reconcile ...";

struct Server {
    /// The store searches read; `serve --watch` replaces it after each
    /// committed write, and each request reads 1 snapshot.
    store: std::sync::RwLock<Arc<store::Store>>,
    encoder: encode::Encoder,
    roots: Vec<String>,
    started: Instant,
}

fn args_map(args: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].strip_prefix("--").ok_or_else(|| anyhow!("unexpected argument {}\n{USAGE}", args[i]))?;
        let v = args.get(i + 1).ok_or_else(|| anyhow!("--{k} needs a value"))?;
        out.push((k.to_string(), v.clone()));
        i += 2;
    }
    Ok(out)
}

fn one(args: &[(String, String)], key: &str) -> Result<String> {
    args.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{key} is required\n{USAGE}"))
}

fn main() -> Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(sub) = argv.first() else { bail!("{USAGE}") };
    if sub == "maint" {
        return maint::main(&argv[1..]);
    }
    if sub == "meta" {
        return meta::cli::run(&argv[1..]);
    }
    let args = args_map(&argv[1..])?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    match sub.as_str() {
        "serve" => rt.block_on(serve(&args)),
        "gate" => rt.block_on(gate::run(&args)),
        "walk" => walk::cli_walk(&args),
        "watch" => walk::watch::cli::cli_watch(&args),
        "index" => index::cli::run(&args),
        "generation" => generation::cli::run(&args),
        "registry" => generation::registry::cli::run(&args),
        "doc-status-refresh" => markdown::cli::run(&args),
        "chunk" => chunk::run(&args),
        "embed" => embed::run(&args),
        "lease" => lease::cli::run(&args),
        "replay" => write::replay::run(&args),
        _ => bail!("{USAGE}"),
    }
}

impl Server {
    fn store(&self) -> Arc<store::Store> {
        self.store.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

async fn serve(args: &[(String, String)]) -> Result<()> {
    let store_dir = one(args, "store")?;
    let socket = PathBuf::from(one(args, "socket")?);
    let mut roots: Vec<String> = args.iter().filter(|(k, _)| k == "project-root").map(|(_, v)| v.clone()).collect();
    let watch = args.iter().any(|(k, v)| k == "watch" && v != "0");
    let started = Instant::now();
    let embedder = Arc::new(embed::Embedder::new(Path::new(&one(args, "models")?), Path::new(&one(args, "ort-lib")?))?);
    let watch_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watcher = if watch {
        let root = paths::resolve(&std::env::current_dir()?.to_string_lossy(), &one(args, "root")?);
        if !roots.contains(&root) {
            roots.push(root.clone());
        }
        walk::watch::cli::install_stop_handler();
        Some(serve_watch::spawn(serve_watch::WatchOptions {
            root: root.clone(),
            store_dir: walk::node_path::resolve(&store_dir),
            meta: Arc::new(index::cli::open_meta(&one(args, "meta")?)?),
            generation_mark: Some(match args.iter().find(|(k, _)| k == "generation-mark") {
                Some((_, v)) => v.clone(),
                None => generation::configured_mark(&generation::default_home())?,
            }),
            embedder: embedder.clone(),
            stop: watch_stop.clone(),
            health: Arc::new(daemon::projects::health::ProjectHealth::new(&root)),
        })?)
    } else {
        None
    };
    if roots.is_empty() {
        bail!("at least one --project-root is required");
    }
    let store = store::Store::open(&store_dir).await?;
    eprintln!(
        "[gmaxd] store version {} rows {} fts {} doc_status {} indices {:?}",
        store.version, store.rows, store.fts_available, store.has_doc_status, store.indices
    );
    let encoder = encode::Encoder::on(embedder);
    if socket.exists() {
        if UnixStream::connect(&socket).await.is_ok() {
            bail!("socket {} is in use", socket.display());
        }
        std::fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket).with_context(|| format!("bind {}", socket.display()))?;
    eprintln!("[gmaxd] listening on {} after {} ms", socket.display(), started.elapsed().as_millis());
    let server = Arc::new(Server { store: std::sync::RwLock::new(Arc::new(store)), encoder, roots, started });
    let mut watch_thread = None;
    if let Some(w) = watcher {
        let (server, handle, dir) = (server.clone(), tokio::runtime::Handle::current(), store_dir.clone());
        watch_thread = Some(w.start(Box::new(move || {
            let current = server.store();
            match handle.block_on(current.reopen(&dir)) {
                Ok(next) => *server.store.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next),
                Err(e) => eprintln!("[gmaxd] store reopen after a commit failed: {e:#}"),
            }
        }))?);
    }
    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::channel::<()>(1);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
    loop {
        tokio::select! {
            _ = stop_rx.recv() => break,
            _ = tick.tick(), if watch_thread.is_some() => {
                let stopped = walk::watch::cli::SIGNALLED.load(std::sync::atomic::Ordering::SeqCst);
                if stopped || watch_thread.as_ref().is_some_and(|t| t.is_finished()) {
                    break;
                }
            }
            accepted = listener.accept() => {
                let (conn, _) = accepted?;
                let server = server.clone();
                let stop = stop_tx.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_conn(server, conn, stop).await {
                        eprintln!("[gmaxd] connection error: {e:#}");
                    }
                });
            }
        }
    }
    drop(listener);
    let _ = std::fs::remove_file(&socket);
    let watched = match watch_thread {
        Some(thread) => {
            watch_stop.store(true, std::sync::atomic::Ordering::SeqCst);
            match tokio::task::spawn_blocking(move || thread.join()).await? {
                Ok(result) => result,
                Err(_) => Err(anyhow!("the watcher thread panicked")),
            }
        }
        None => Ok(()),
    };
    eprintln!("[gmaxd] {}", process_usage());
    watched
}

/// Peak resident memory and CPU time of this process, from /proc.
fn process_usage() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status.lines().find(|l| l.starts_with(name)).map(|l| l[name.len()..].trim().to_string()).unwrap_or_default()
    };
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(')').map(|(_, r)| r).unwrap_or("");
    let f: Vec<&str> = after.split_whitespace().collect();
    let ticks = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) / 100.0;
    format!("usage peak_rss={} rss={} user_cpu_s={:.2} sys_cpu_s={:.2}", field("VmHWM:"), field("VmRSS:"), ticks(11), ticks(12))
}

async fn handle_conn(server: Arc<Server>, conn: UnixStream, stop: tokio::sync::mpsc::Sender<()>) -> Result<()> {
    let (read, mut write) = conn.into_split();
    let mut reader = BufReader::new(tokio::io::AsyncReadExt::take(read, 1_000_000));
    let mut line = String::new();
    if reader.read_line(&mut line).await? == 0 || !line.ends_with('\n') {
        return Ok(());
    }
    let (reply, shutdown) = match serde_json::from_str::<Value>(line.trim_end_matches('\n')) {
        Ok(Value::Object(cmd)) => {
            let shutdown = cmd.get("cmd").and_then(|v| v.as_str()) == Some("shutdown");
            (daemon::dispatch(&server, &cmd).await, shutdown)
        }
        Ok(_) => (daemon::Reply::Line(json!({"ok": false, "error": "unknown command: undefined"})), false),
        Err(_) => (daemon::Reply::Line(json!({"ok": false, "error": "invalid JSON"})), false),
    };
    match reply {
        daemon::Reply::Line(resp) => {
            let mut out = serde_json::to_string(&resp)?;
            out.push('\n');
            write.write_all(out.as_bytes()).await?;
        }
        daemon::Reply::Stream(mut rx) => {
            // startHeartbeat: a heartbeat line every 5 s keeps the client's
            // watchdog from firing while no progress arrives.
            let mut beat = tokio::time::interval(std::time::Duration::from_secs(5));
            beat.tick().await;
            loop {
                let line = tokio::select! {
                    next = rx.recv() => match next {
                        Some(v) => v,
                        None => break,
                    },
                    _ = beat.tick() => json!({"type": "heartbeat", "ts": walk::watch::recovery::now_ms()}),
                };
                let mut out = serde_json::to_string(&line)?;
                out.push('\n');
                if write.write_all(out.as_bytes()).await.is_err() {
                    // The client went away: dropping the receiver tells the
                    // handler, as Node's abort on close does.
                    return Ok(());
                }
            }
        }
    }
    write.shutdown().await?;
    if shutdown {
        let _ = stop.send(()).await;
    }
    Ok(())
}

/// `String(value || "")`.
fn js_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
        Some(Value::Bool(true)) => "true".into(),
        _ => String::new(),
    }
}

/// `resolveContainedPath(root, input)` as the search case calls it.
fn resolve_contained(root: &str, input: &str) -> Result<String> {
    Ok(paths::contained(root, input)?)
}

fn valid_max_per_file(v: Option<&Value>) -> Result<Option<usize>, ()> {
    match v {
        None => Ok(None),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f >= 1.0 && f <= 9_007_199_254_740_991.0 => Ok(Some(f as usize)),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

/// The `search` / `search-v2` case of `handleCommand` and `handleDaemonSearch`.
async fn handle_search(server: &Server, cmd: &Map<String, Value>, is_v2: bool) -> Result<Value> {
    let err = |e: &str| Ok(json!({"ok": false, "error": e}));
    let project_root = js_string(cmd.get("projectRoot"));
    if project_root.is_empty() {
        return err("missing projectRoot");
    }
    let query = js_string(cmd.get("query"));
    if query.is_empty() {
        return err("missing query");
    }
    let limit = match cmd.get("limit") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        _ => 10.0,
    };
    let Ok(max_per_file) = valid_max_per_file(cmd.get("maxPerFile")) else {
        return err("invalid maxPerFile");
    };
    if !(limit.fract() == 0.0 && (1.0..=1000.0).contains(&limit)) {
        return err("invalid limit");
    }
    let filters = cmd.get("filters").filter(|f| f.is_object());
    let project_roots = filters.and_then(|f| f.get("projectRoots"));
    let eligible = |r: &str| server.roots.iter().any(|x| x == r);
    if is_v2 {
        let Some(list) = project_roots.and_then(|v| v.as_array()).filter(|l| !l.is_empty()) else {
            return err("missing projectRoots");
        };
        if list.iter().any(|r| r.as_str().is_none_or(|s| !eligible(s))) {
            return err("invalid projectRoots");
        }
        if filters.is_some_and(|f| f.get("inPrefixes").is_some() || f.get("excludePrefixes").is_some()) {
            return err("project path filters are not valid for cross-project search");
        }
    } else if project_roots.is_some() {
        return err("projectRoots requires search-v2");
    } else {
        if let Some(legacy) = filters.and_then(|f| f.get("project_roots")).and_then(|v| v.as_str()) {
            if legacy.split(',').any(|r| !eligible(r)) {
                return err("invalid project_roots");
            }
        }
        for key in ["inPrefixes", "excludePrefixes"] {
            if let Some(list) = filters.and_then(|f| f.get(key)).and_then(|v| v.as_array()) {
                for p in list.iter().filter_map(|v| v.as_str()) {
                    resolve_contained(&project_root, p)?;
                }
            }
        }
    }
    let path_prefix = match cmd.get("pathPrefix") {
        Some(Value::String(p)) => {
            if is_v2 {
                return err("pathPrefix is not valid for cross-project search");
            }
            Some(format!("{}/", resolve_contained(&project_root, p)?.trim_end_matches('/')))
        }
        _ => None,
    };
    if !eligible(&project_root) {
        return Ok(json!({"ok": false, "error": "project not watched", "hint": format!("run: gmax add {project_root}")}));
    }
    let diagnostics = cmd.get("diagnostics") == Some(&Value::Bool(true));
    let seeds = match seed::build_seed_context(cmd.get("seeds").filter(|s| s.is_object())) {
        Ok(s) => s,
        Err(e) => return Ok(json!({"ok": false, "error": "search_failed", "hint": e})),
    };
    let opts = search::SearchOptions {
        rerank: cmd.get("rerank") == Some(&Value::Bool(true)),
        explain: cmd.get("explain") == Some(&Value::Bool(true)),
        diagnostics,
        max_per_file,
        history: cmd.get("history") == Some(&Value::Bool(true)),
        project_root: Some(project_root.clone()),
        seeds,
        debug_stages: cmd.get("debugStages") == Some(&Value::Bool(true)),
    };
    let store = server.store();
    let result = match search::search(
        &store,
        &server.encoder,
        &query,
        Some(limit as usize),
        &opts,
        filters,
        path_prefix.as_deref(),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => return Ok(json!({"ok": false, "error": "search_failed", "hint": format!("{e:#}")})),
    };
    let t = result.timings;
    eprintln!(
        "[gmaxd] search {}ms: encode {}ms, vector {}ms, fts {}ms, rerank {}ms, {} results",
        t.total_ms,
        t.encode_ms,
        t.vector_ms,
        t.fts_ms,
        t.rerank_ms,
        result.data.len()
    );
    let skeleton_paths = (cmd.get("includeSkeletons") == Some(&Value::Bool(true)) && !result.data.is_empty())
        .then(|| answer::skeleton_paths(&result.data, cmd.get("skeletonLimit")));
    let mut resp = Map::new();
    resp.insert("ok".into(), json!(true));
    resp.insert("data".into(), Value::Array(result.data));
    if !result.warnings.is_empty() {
        resp.insert("warnings".into(), json!(result.warnings));
    }
    if diagnostics {
        if let Some(d) = result.diagnostics {
            resp.insert("diagnostics".into(), d);
        }
    }
    // A read-only daemon has no watcher or index queue: the answer is Node's
    // `indexState` for an indexed project no session watches, where
    // `WatcherManager.health` leaves out the reconcile, catch-up and recovery
    // fields and `progress.queue` is absent.
    resp.insert(
        "indexState".into(),
        json!({
            "indexing": false,
            "pendingFiles": 0,
            "verifying": false,
            "failedFiles": 0,
            "degraded": false,
            "watcherMode": "native",
            "catchupRunning": false,
            "overflowCount": 0,
        }),
    );
    let mut skeletons = None;
    if let Some(paths) = skeleton_paths {
        let mut found = Map::new();
        for p in paths {
            if let Some(sk) = verbs::rows::stored_skeleton(&store, &p).await {
                found.insert(p, Value::String(sk));
            }
        }
        skeletons = Some(found);
    }
    // A 1-hop graph around the raw query over the whole project; left out
    // when it cannot be built, as Node's best-effort graph is.
    let graph = if cmd.get("includeGraph") == Some(&Value::Bool(true)) {
        verbs::graph::builder::Builder::new(&store, Some(&project_root), &[])
            .build_graph_multi_hop(&query, 1, None)
            .await
            .ok()
    } else {
        None
    };
    answer::attach(&mut resp, skeletons, graph);
    if let Some(d) = result.debug_stages {
        resp.insert("debugStages".into(), d);
    }
    let resp = Value::Object(resp);
    let size = serde_json::to_string(&resp).map(|s| s.len()).unwrap_or(0);
    if size > 2 * 1024 * 1024 && !opts.debug_stages {
        return Ok(json!({"ok": false, "error": "oversize", "hint": format!("{size} bytes — falling back to in-process search")}));
    }
    Ok(resp)
}
