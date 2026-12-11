//! Node's in-process search for the paths that find no daemon: `Searcher`
//! (`src/lib/search/searcher.ts`, ported as `crate::search`) embedding the
//! query on a worker pool (`getWorkerPool`, `WorkerPool.encodeQuery` in
//! `src/lib/workers/pool.ts`). gmaxd's ONNX embedder stands in for the
//! pool's worker and is loaded once per process.
//!
//! Callers decide before printing anything: [`can_embed`] is false wherever
//! Node's worker would do something this process does not (download models,
//! run MLX or another model tier), and [`top_k`] is `None` for a limit the
//! port cannot carry; both mean a hand-off to Node. [`spawn_denied`] is the
//! pool's quarantine refusal. The `[pool]` lines Node's pool writes come back
//! in [`Searched::log`] for the caller to print in Node's order.

use crate::cli::home::{global_root, shared_root};
use crate::cli::store_access::Failure;
use crate::encode::Encoder;
use crate::search::{SearchOptions, SearchResponse};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// `os.homedir()/.gmax`, where Node keeps models.
fn models_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".gmax")
}

/// Whether `ensureSetup()` would do nothing: its directories exist and both
/// models are downloaded.
pub fn setup_ready() -> bool {
    let shared = shared_root();
    if ![global_root(), shared.join("models"), shared.join("grammars")].iter().all(|d| d.exists()) {
        return false;
    }
    let models = models_home().join("models");
    let Some(tier) = crate::generation::model_tier(crate::generation::DEFAULT_MODEL_TIER) else { return false };
    let dense = tier.onnx_model.split('/').fold(models.clone(), |p, s| p.join(s)).join("onnx").join("model_quantized.onnx");
    let colbert = crate::embed::COLBERT_MODEL.split('/').fold(models, |p, s| p.join(s));
    dense.exists() && colbert.exists()
}

/// `onnxRuntimeLibrary()`: `onnxruntime-node` as `require.resolve` finds it
/// from Node's CLI entry (`GMAX_NODE_ENTRY`, else the installed
/// `dist/bin.js`), then its bundled library for this platform. Only the
/// entry's folder is read, so the entry file itself need not exist.
fn onnx_runtime_library() -> PathBuf {
    let entry = std::env::var("GMAX_NODE_ENTRY").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| {
        format!("{}/.local/lib/node_modules/grepmax/dist/bin.js", std::env::var("HOME").unwrap_or_default())
    });
    let start = Path::new(&entry).parent().map(Path::to_path_buf).unwrap_or_default();
    let pkg = start
        .ancestors()
        .filter(|d| d.file_name().is_none_or(|n| n != "node_modules"))
        .map(|d| d.join("node_modules").join("onnxruntime-node"))
        .find(|d| d.join("package.json").is_file())
        .and_then(|d| std::fs::canonicalize(d).ok())
        .unwrap_or_else(|| start.join("node_modules").join("onnxruntime-node"));
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    pkg.join("bin/napi-v6").join(std::env::consts::OS).join(arch).join("libonnxruntime.so.1")
}

/// `readGlobalConfig().embedMode`: the stored mode when truthy, else the
/// host's default.
fn embed_mode(config: &Map<String, Value>) -> String {
    match config.get("embedMode") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(v) if crate::cli::footer::truthy(Some(v)) => crate::cli::out::json_stringify(v),
        _ => (if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" }).into(),
    }
}

/// Whether this process embeds a query as the pool's worker would for
/// `config` (the global config, or a secondary store's): the models are in
/// place, ONNX Runtime is found, the mode is `cpu` and the configured
/// generation is the one `crate::embed` runs (`embeddingEnv` in `pool.ts`).
pub fn can_embed(config: &Map<String, Value>) -> bool {
    let configured = crate::generation::resolve_generation(config).ok().map(|g| g.fingerprint);
    setup_ready()
        && onnx_runtime_library().is_file()
        && embed_mode(config) == "cpu"
        && configured == Some(crate::generation::embedder_generation().fingerprint)
}

/// `top_k` as `Searcher.search` uses it, which reads it only as
/// `max(k * 5, 500)`, `max(40, k)` and a `length >= k` break: a positive
/// integer, or a fraction below 40, which acts as its ceiling. `None` for
/// anything else (NaN, 0, negative, a larger fraction).
pub fn top_k(limit: f64) -> Option<usize> {
    if !limit.is_finite() || limit < 1.0 {
        return None;
    }
    if limit.fract() == 0.0 {
        return Some(limit as usize);
    }
    (limit < 40.0).then(|| limit.ceil() as usize)
}

/// `spawnWorker`'s quarantine check on Linux (`daemonStartDeniedReason`):
/// the `[pool]` line it logs, then the error the search throws.
pub fn spawn_denied() -> Option<String> {
    let reason = crate::cli::ipc::daemon_start_denied_reason()?;
    let denied = format!("Worker spawn denied: {reason}");
    crate::cli::out::stderr(&format!("[pool] {denied}\n"));
    Some(denied)
}

/// The query encoder, loaded on first use.
static ENCODER: Mutex<Option<Arc<Encoder>>> = Mutex::new(None);
/// Whether `getWorkerPool()`'s pool has spawned its worker in this process.
static SPAWNED: AtomicBool = AtomicBool::new(false);

/// The encoder at the pool's ONNX thread count, as `gmaxd serve` builds it,
/// and how long loading it took this call.
fn encoder() -> anyhow::Result<(Arc<Encoder>, u128)> {
    let mut slot = ENCODER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = slot.as_ref() {
        return Ok((e.clone(), 0));
    }
    let started = Instant::now();
    let threads = crate::daemon::commands::projects::host::pool_onnx_threads(&global_root());
    let embedder = crate::embed::Embedder::with_threads(&models_home().join("models"), &onnx_runtime_library(), threads)?;
    let e = Arc::new(Encoder::on(Arc::new(embedder)));
    *slot = Some(e.clone());
    Ok((e, started.elapsed().as_millis()))
}

/// `Searcher.search`'s options as the CLI and MCP pass them: `projectRoot`
/// and `rerank`, the rest unset.
pub fn options(project_root: &str, rerank: bool) -> SearchOptions {
    SearchOptions {
        rerank,
        explain: false,
        diagnostics: false,
        max_per_file: None,
        history: false,
        project_root: Some(project_root.to_string()),
        seeds: Default::default(),
        debug_stages: false,
    }
}

/// `Searcher.search(query, topK, options, filters, pathPrefix)`'s arguments.
pub struct Request<'a> {
    pub query: &'a str,
    pub top_k: usize,
    pub opts: SearchOptions,
    pub filters: Option<&'a Value>,
    pub path_prefix: Option<&'a str>,
    /// A pool of its own (an MCP secondary store's `new WorkerPool`), which
    /// spawns its worker on every call; else the process's shared pool.
    pub own_pool: bool,
}

/// What the search returned and the `[pool]` lines written while it ran.
pub struct Searched {
    pub response: anyhow::Result<SearchResponse>,
    pub log: Vec<String>,
}

impl Searched {
    /// Writes the `[pool]` lines to stderr.
    pub fn print_log(&self) {
        for line in &self.log {
            crate::cli::out::stderr(&format!("{line}\n"));
        }
    }
}

/// `[pool] spawn PID:<pid> (1/<max(1, WORKER_THREADS)>)`.
fn spawn_line() -> String {
    let w = crate::daemon::commands::projects::host::workers(&global_root());
    let threads = w.setting["value"].as_f64().unwrap_or(1.0).max(1.0);
    format!("[pool] spawn PID:{} (1/{})", std::process::id(), crate::cli::out::js_number(threads))
}

/// `new Searcher(vectorDb).search(...)` over `store`, the query embedded
/// in this process.
pub async fn search(store: &crate::store::Store, req: Request<'_>) -> Searched {
    let mut log = vec![];
    if req.own_pool || !SPAWNED.swap(true, Ordering::SeqCst) {
        log.push(spawn_line());
    }
    let (encoder, waited) = match encoder() {
        Ok(e) => e,
        Err(e) => return Searched { response: Err(e), log },
    };
    let response = crate::search::search(store, &encoder, req.query, Some(req.top_k), &req.opts, req.filters, req.path_prefix).await;
    let encoded = match &response {
        Ok(r) => Some(r.timings.encode_ms),
        Err(e) if e.to_string().starts_with("query embedding failed") => None,
        Err(_) => Some(0),
    };
    if let Some(encoded) = encoded {
        log.push(format!("[pool] encodeQuery waited {waited}ms, encoded {encoded}ms"));
    }
    Searched { response, log }
}

/// `withLocalStore(lancedbDir, (deps) => new Searcher(deps.vectorDb).search(
/// query, limit, {rerank, projectRoot}, {}, `${projectRoot}/`))`, as
/// `context` and `skeleton` run it with no daemon. `None` when it has to
/// run in Node; nothing is printed then.
pub fn search_project(project_root: &str, query: &str, limit: f64, rerank: bool) -> Result<Option<Vec<Value>>, Failure> {
    let lancedb_dir = crate::cli::project::ensure_project_paths(project_root).lancedb_dir;
    let config = crate::generation::config::read_global_config(&global_root());
    let Some(top_k) = top_k(limit) else { return Ok(None) };
    if !can_embed(&config) || !table_exists(&lancedb_dir) {
        return Ok(None);
    }
    let prefix = format!("{project_root}/");
    let filters = json!({});
    crate::cli::project::with_local_store(&lancedb_dir, async |store| {
        if let Some(denied) = spawn_denied() {
            anyhow::bail!(denied);
        }
        let request = Request { query, top_k, opts: options(project_root, rerank), filters: Some(&filters), path_prefix: Some(&prefix), own_pool: false };
        let searched = search(store, request).await;
        searched.print_log();
        Ok(Some(searched.response?.data))
    })
}

/// Whether the store at `lancedb_dir` has its table; Node's `ensureTable`
/// would create a missing one, which only Node does.
pub fn table_exists(lancedb_dir: &str) -> bool {
    Path::new(lancedb_dir).join(format!("{}.lance", crate::store::TABLE_NAME)).is_dir()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn limits_the_port_carries() {
        assert_eq!(top_k(5.0), Some(5));
        assert_eq!(top_k(2.5), Some(3));
        assert_eq!(top_k(45.5), None);
        assert_eq!(top_k(0.0), None);
        assert_eq!(top_k(-1.0), None);
        assert_eq!(top_k(f64::NAN), None);
    }

    #[test]
    fn embed_mode_defaults_when_falsy() {
        let mode = |v: Value| embed_mode(json!({"embedMode": v}).as_object().unwrap());
        let host = if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" };
        assert_eq!(mode(json!("")), host);
        assert_eq!(mode(json!(null)), host);
        assert_eq!(mode(json!("gpu")), "gpu");
        assert_eq!(embed_mode(&Map::new()), host);
    }
}
