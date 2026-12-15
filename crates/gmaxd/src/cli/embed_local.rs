//! Node's in-process search for the paths that find no daemon: `Searcher`
//! (`src/lib/search/searcher.ts`, ported as `crate::search`) embedding the
//! query on a worker pool (`getWorkerPool`, `WorkerPool.encodeQuery` in
//! `src/lib/workers/pool.ts`). gmaxd's ONNX embedder stands in for the
//! pool's worker and is loaded once per process.
//!
//! Callers decide before printing anything: [`could_embed_tier`] is false
//! for a custom embedding model or no ONNX Runtime, and [`could_sync`] for
//! indexing on the gemma2 tier; each is refused with the reason
//! [`cannot_embed`] or [`cannot_sync`] gives. An embed mode other than
//! `cpu` asks the MLX sidecar for the dense vector first, as the worker does
//! ([`dense_backend`], `crate::embed::mlx`), on the shared pool's worker
//! state ([`WORKER`]) or, for a pool of its own, a fresh one. [`spawn_denied`] is the
//! pool's quarantine refusal. The `[pool]` lines Node's pool writes come back
//! in [`Searched::log`] for the caller to print in Node's order.

use crate::cli::admin::index_local::onnx_runtime_library;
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
    PathBuf::from(crate::sys::host::home_dir()).join(".gmax")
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

/// `readGlobalConfig().embedMode`: the stored mode when truthy, else the
/// host's default.
pub fn embed_mode(config: &Map<String, Value>) -> String {
    match config.get("embedMode") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(v) if crate::cli::footer::truthy(Some(v)) => crate::cli::out::json_stringify(v),
        _ => (if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" }).into(),
    }
}

/// The model tier `config` configures when its generation is that tier's
/// own (`isOnnxFallbackCompatible`, gemma2 included): the one the pool's
/// worker runs. `None` for a custom generation or one that does not resolve.
pub fn configured_tier(config: &Map<String, Value>) -> Option<&'static crate::generation::ModelTier> {
    let g = crate::generation::resolve_generation(config).ok()?;
    let tier = crate::generation::model_tier(&g.identity.tier)?;
    let mut input = Map::new();
    input.insert("modelTier".into(), json!(tier.id));
    let stock = crate::generation::resolve_generation(&input).ok()?;
    (stock.fingerprint == g.fingerprint).then_some(tier)
}

/// The generation an in-process sync embeds for `config`: the configured
/// tier's own when it is one [`shared_embedder`] loads on ONNX (`small` or
/// `standard`), else `None`.
pub fn sync_generation(config: &Map<String, Value>) -> Option<crate::generation::Generation> {
    configured_tier(config).filter(|t| t.id != "gemma2")?;
    crate::generation::resolve_generation(config).ok()
}

/// Whether this process indexes in-process as Node's direct mode would for
/// `config` once setup has run: not the gemma2 profile, a tier the embedder
/// loads ([`sync_generation`]) and ONNX Runtime in place.
pub fn could_sync(config: &Map<String, Value>) -> bool {
    !crate::cli::ipc::gemma2_profile() && sync_generation(config).is_some() && Path::new(&onnx_runtime_library()).is_file()
}

/// [`could_sync`] with first-run setup done.
pub fn can_sync(config: &Map<String, Value>) -> bool {
    setup_ready() && could_sync(config)
}

/// `new VectorDB(dir)`'s width: `readGlobalConfig().vectorDim`, the
/// configured tier's when the file names none.
pub fn table_dim(config: &Map<String, Value>) -> i32 {
    let stored = config.get("vectorDim").and_then(Value::as_f64).filter(|d| d.fract() == 0.0 && *d > 0.0 && *d <= i32::MAX as f64);
    let tier = config.get("modelTier").and_then(Value::as_str).and_then(crate::generation::model_tier);
    stored.map_or_else(|| tier.map_or(crate::embed::VECTOR_DIM as i32, |t| t.vector_dim as i32), |d| d as i32)
}

/// Whether this process embeds a query as the pool's worker would for
/// `config`, for every model tier that worker runs: `small` and
/// `standard` on ONNX (MLX first for a mode other than `cpu`), and `gemma2`,
/// whose worker refuses at start off its profile ([`worker_refusal`]) and on
/// it asks the MLX sidecar with `gemma2Query`'s prefix, never falling back
/// to ONNX (`Encoder::encode_query_mlx`). Missing models fail in the
/// encoder, as in Node's worker.
pub fn could_embed_tier(config: &Map<String, Value>) -> bool {
    configured_tier(config).is_some() && Path::new(&onnx_runtime_library()).is_file()
}

/// Why [`could_embed_tier`] is false for `config`, for a refusal: no ONNX
/// Runtime, or a custom embedding model.
pub fn cannot_embed() -> String {
    let lib = onnx_runtime_library();
    if !Path::new(&lib).is_file() {
        return crate::cli::admin::index_local::onnx_runtime_missing()
            .unwrap_or_else(|| format!("ONNX Runtime is missing at {lib}; reinstall grepmax so its onnxruntime-node dependency is in place"));
    }
    "the configured embedding model is a custom one, not the small, standard or gemma2 tier; set a tier with gmax config --model-tier small".into()
}

/// Why [`could_sync`] is false for `config` once ONNX Runtime and the model
/// are in place: the gemma2 tier or profile, which only Node's in-process
/// indexing ran (its daemon and watcher refuse the profile).
pub fn cannot_sync(config: &Map<String, Value>) -> String {
    if !could_embed_tier(config) {
        return cannot_embed();
    }
    "indexing on the gemma2 tier (or with GMAX_GEMMA_PROFILE=1) is not supported; use the small or standard tier (gmax config --model-tier small)".into()
}

/// `assertGemma2Profile` as the pool's worker runs it at start: the error
/// its constructor throws, or `None` when the worker starts.
pub fn worker_refusal(config: &Map<String, Value>) -> Option<&'static str> {
    let gemma = configured_tier(config).is_some_and(|t| t.id == "gemma2");
    let profile = std::env::var("GMAX_GEMMA_PROFILE").as_deref() == Ok("1");
    if profile && !gemma {
        return Some("Gemma profile requires the configured gemma2 tier; run gmax config --model-tier gemma2 --embed-mode gpu");
    }
    if !gemma {
        return None;
    }
    let port = std::env::var("MLX_EMBED_PORT").ok().and_then(|p| p.trim().parse::<u32>().ok());
    let home = std::env::var("GMAX_HOME").ok().filter(|h| !h.is_empty());
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(crate::paths::resolve(".", &p.to_string_lossy())));
    let valid = cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && embed_mode(config) == "gpu"
        && profile
        && home.is_some_and(|h| canonical(Path::new(&h)) != canonical(&models_home()))
        && port.is_some_and(|p| (1024..=65535).contains(&p) && ![8100, 8101, 8079].contains(&p));
    (!valid).then_some(
        "Gemma requires Apple Silicon GPU, GMAX_GEMMA_PROFILE=1, a separate GMAX_HOME and a separate MLX_EMBED_PORT (for example 18100); keep the Small profile unchanged",
    )
}

/// What the pool writes when its worker throws `refusal` at start: the
/// worker's uncaught `Error:` line, its exit, the respawn, and the new
/// worker's spawn line; the task it held fails, so the query's embedding.
fn worker_crash(refusal: &str) -> Vec<String> {
    vec![
        format!("Error: {refusal}"),
        format!("[pool] Worker PID:{} exit (code:1 signal:null pending=1)", std::process::id()),
        "[pool] respawn #1 after exit (workers=0 pending=false)".into(),
        spawn_line(),
    ]
}

/// The pool's worker's dense backend for `config`: its embed mode and the
/// configured generation's MLX model (`mlxEmbed`'s options); `None` for
/// `cpu`, which never calls the sidecar.
pub fn dense_backend(config: &Map<String, Value>) -> Option<crate::embed::mlx::Backend> {
    let mode = embed_mode(config);
    if mode == "cpu" {
        return None;
    }
    let g = crate::generation::resolve_generation(config).ok()?;
    let gemma = g.identity.mlx_model == crate::generation::GEMMA2.model;
    Some(crate::embed::mlx::Backend {
        mode,
        model: g.identity.mlx_model.to_string(),
        dim: g.identity.vector_dim as u64,
        contract: gemma.then(|| crate::generation::GEMMA2.digest.to_string()),
    })
}

/// The global config's [`dense_backend`].
pub fn global_dense_backend() -> Option<crate::embed::mlx::Backend> {
    dense_backend(&crate::generation::config::read_global_config(&global_root()))
}

/// The MLX state of the process's shared pool's worker.
pub static WORKER: crate::embed::mlx::Client = crate::embed::mlx::Client::new();

/// `pool.encodeQuery(query)` on the worker whose MLX state is `client`.
fn embed_on(encoder: &Encoder, query: &str, client: &crate::embed::mlx::Client, backend: Option<&crate::embed::mlx::Backend>) -> anyhow::Result<crate::search::Embedded> {
    crate::search::embed_on(encoder, query, backend.map(|b| (client, b)))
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

/// The encoder at the pool's ONNX thread count, as `gmaxd serve` builds it.
struct Loaded {
    encoder: Arc<Encoder>,
    /// How long this call waited for another call's use of the encoder, the
    /// pool's time in its queue.
    waited: u128,
    /// How long loading it took this call, which Node's worker spends inside
    /// its first task and so counts as encoding.
    load_ms: u128,
}

/// The encoder, or the query embedding's failure with what the pool wrote
/// added to `log`: a worker that refuses at start ([`worker_refusal`]), or
/// models it cannot load.
fn encoder(log: &mut Vec<String>) -> anyhow::Result<Loaded> {
    let config = crate::generation::config::read_global_config(&global_root());
    if let Some(refusal) = worker_refusal(&config) {
        log.extend(worker_crash(refusal));
        anyhow::bail!(crate::search::QUERY_EMBEDDING_FAILED);
    }
    loaded_encoder().map_err(|_| anyhow::anyhow!(crate::search::QUERY_EMBEDDING_FAILED))
}

fn loaded_encoder() -> anyhow::Result<Loaded> {
    let asked = Instant::now();
    let mut slot = ENCODER.lock().unwrap_or_else(|e| e.into_inner());
    let waited = asked.elapsed().as_millis();
    if let Some(e) = slot.as_ref() {
        return Ok(Loaded { encoder: e.clone(), waited, load_ms: 0 });
    }
    let started = Instant::now();
    let threads = crate::daemon::commands::projects::host::pool_onnx_threads(&global_root());
    let e = Arc::new(Encoder::on(shared_embedder(threads)?));
    *slot = Some(e.clone());
    Ok(Loaded { encoder: e, waited, load_ms: started.elapsed().as_millis() })
}

/// The first embedder this process loaded, whose ONNX Runtime environment
/// every later one shares: ONNX Runtime allows 1 per process.
static FIRST_EMBEDDER: Mutex<Option<Arc<crate::embed::Embedder>>> = Mutex::new(None);

/// Models at `threads` intra-op threads in this process's one environment,
/// so an in-process sync and the search after it can both embed.
pub fn shared_embedder(threads: usize) -> anyhow::Result<Arc<crate::embed::Embedder>> {
    let models = models_home().join("models");
    let mut first = FIRST_EMBEDDER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = first.as_ref() {
        return Ok(Arc::new(e.sibling(&models, threads)?));
    }
    // The global config's tier, as `getWorkerPool()` reads it for its worker.
    let config = crate::generation::config::read_global_config(&global_root());
    let ort = Path::new(&onnx_runtime_library()).to_path_buf();
    let tier = configured_tier(&config);
    let e = Arc::new(if tier.is_some_and(|t| t.id == "gemma2") {
        // The gemma2 worker loads ColBERT only, on its first query; its dense
        // vector comes from the sidecar alone.
        crate::embed::Embedder::deferred(&models, &ort, threads)
    } else {
        let (dense, dim) = tier.map_or((crate::embed::DENSE_MODEL, crate::embed::VECTOR_DIM), |t| (t.onnx_model, t.vector_dim as usize));
        crate::embed::Embedder::for_tier(&models, &ort, threads, dense, dim)?
    });
    *first = Some(e.clone());
    Ok(e)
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
pub struct Searched<T = SearchResponse> {
    pub response: anyhow::Result<T>,
    pub log: Vec<String>,
}

impl<T> Searched<T> {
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

/// `new Searcher(vectorDb)` in Node's CLI: `getWorkerPool()` spawns the
/// process's pool, writing its `[pool]` line, the first time it is asked.
pub fn spawn_pool() {
    if !SPAWNED.swap(true, Ordering::SeqCst) {
        crate::cli::out::stderr(&format!("{}\n", spawn_line()));
    }
}

/// `Searcher.search` on a store with no table: the query is embedded
/// before the search's first lookup creates the table. The `[pool]` lines,
/// and the error the search throws when embedding fails.
pub fn encode_only(query: &str) -> Searched<()> {
    let mut log = vec![];
    if !SPAWNED.swap(true, Ordering::SeqCst) {
        log.push(spawn_line());
    }
    let Loaded { encoder, waited, load_ms } = match encoder(&mut log) {
        Ok(e) => e,
        Err(e) => return Searched { response: Err(e), log },
    };
    let started = Instant::now();
    let (response, held) = crate::embed::mlx::captured(|| embed_on(&encoder, query, &WORKER, global_dense_backend().as_ref()).map(drop));
    log.extend(held);
    if response.is_ok() {
        log.push(format!("[pool] encodeQuery waited {waited}ms, encoded {}ms", load_ms + started.elapsed().as_millis()));
    }
    Searched { response, log }
}

/// `pool.encodeQuery(query)` as `Searcher.search` runs it, before its first
/// lookup takes the store's lease: the spawn line, then the encode, whose
/// line is written when it ends, as the pool writes it. `backend` is the
/// pool's dense backend ([`dense_backend`]); a pool of its own has a fresh
/// worker, so fresh MLX state.
pub fn embed_query(query: &str, own_pool: bool, backend: Option<&crate::embed::mlx::Backend>) -> anyhow::Result<crate::search::Embedded> {
    if own_pool || !SPAWNED.swap(true, Ordering::SeqCst) {
        crate::cli::out::stderr(&format!("{}\n", spawn_line()));
    }
    let mut log = vec![];
    let loaded = encoder(&mut log);
    for line in log {
        crate::cli::out::stderr(&format!("{line}\n"));
    }
    let Loaded { encoder, waited, load_ms } = loaded?;
    let fresh = crate::embed::mlx::Client::new();
    let embedded = embed_on(&encoder, query, if own_pool { &fresh } else { &WORKER }, backend)?;
    crate::cli::out::stderr(&format!("[pool] encodeQuery waited {waited}ms, encoded {}ms\n", load_ms + embedded.encode_ms));
    Ok(embedded)
}

/// `new Searcher(vectorDb).search(...)` over `store`, the query embedded
/// in this process.
pub async fn search(store: &crate::store::Store, req: Request<'_>) -> Searched {
    let top_k = req.top_k as f64;
    search_at(store, req, top_k).await
}

/// [`search`] with `topK` as the JavaScript number it is, a fraction or a
/// limit below 1 included ([`crate::search::carried_limit`]).
pub async fn search_at(store: &crate::store::Store, req: Request<'_>, top_k: f64) -> Searched {
    let mut log = vec![];
    if req.own_pool || !SPAWNED.swap(true, Ordering::SeqCst) {
        log.push(spawn_line());
    }
    let Loaded { encoder, waited, load_ms } = match encoder(&mut log) {
        Ok(e) => e,
        Err(e) => return Searched { response: Err(e), log },
    };
    let fresh = crate::embed::mlx::Client::new();
    let client = if req.own_pool { &fresh } else { &WORKER };
    let (embedded, held) = crate::embed::mlx::captured(|| embed_on(&encoder, req.query, client, global_dense_backend().as_ref()));
    log.extend(held);
    let response = match embedded {
        Ok(embedded) => crate::search::search_embedded(store, embedded, req.query, Some(top_k), &req.opts, req.filters, req.path_prefix).await,
        Err(e) => Err(e),
    };
    let encoded = match &response {
        Ok(r) => Some(load_ms + r.timings.encode_ms),
        Err(e) if e.to_string() == crate::search::QUERY_EMBEDDING_FAILED => None,
        Err(_) => Some(load_ms),
    };
    if let Some(encoded) = encoded {
        log.push(format!("[pool] encodeQuery waited {waited}ms, encoded {encoded}ms"));
    }
    Searched { response, log }
}

/// `withLocalStore(lancedbDir, (deps) => new Searcher(deps.vectorDb).search(
/// query, limit, {rerank, projectRoot}, {}, `${projectRoot}/`))`, as
/// `context` and `skeleton` run it with no daemon. A store with no table
/// gets one at the search's first lookup, after the query is embedded, as
/// MCP's local search makes it (`mcp::exec::local_search`). `None` when
/// this process cannot embed as the pool's worker would ([`could_embed_tier`]), or
/// for a fraction whose candidates `Searcher.search` would count past 500;
/// nothing is printed then.
pub fn search_project(project_root: &str, query: &str, limit: f64, rerank: bool) -> Result<Option<Vec<Value>>, Failure> {
    let lancedb_dir = crate::cli::project::ensure_project_paths(project_root).lancedb_dir;
    let config = crate::generation::config::read_global_config(&global_root());
    let Some(limit) = crate::search::carried_limit(limit) else { return Ok(None) };
    // Node's `context` and `skeleton` call no `ensureSetup()`: missing
    // models fail in the worker, as the query's embedding.
    if !could_embed_tier(&config) {
        return Ok(None);
    }
    let prefix = format!("{project_root}/");
    let filters = json!({});
    let opts = options(project_root, rerank);
    if !table_exists(&lancedb_dir) {
        if let Some(denied) = spawn_denied() {
            return Err(Failure::Error(denied));
        }
        let embedded = embed_query(query, false, global_dense_backend().as_ref())?;
        return with_new_table(&lancedb_dir, async |store| {
            let response = crate::search::search_embedded(store, embedded, query, Some(limit), &opts, Some(&filters), Some(&prefix)).await?;
            Ok(Some(response.data))
        });
    }
    crate::cli::project::with_local_store(&lancedb_dir, async |store| {
        if let Some(denied) = spawn_denied() {
            anyhow::bail!(denied);
        }
        let request = Request { query, top_k: 0, opts, filters: Some(&filters), path_prefix: Some(&prefix), own_pool: false };
        let searched = search_at(store, request, limit).await;
        searched.print_log();
        Ok(Some(searched.response?.data))
    })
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

/// Whether the store at `lancedb_dir` has its table. Node's `ensureTable`
/// creates a missing one at the search's first lookup: MCP's local search
/// does so too (`mcp::exec::local_search`), the CLI's searches hand off.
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
    fn tiers_the_worker_runs() {
        let cfg = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(configured_tier(&cfg(json!({"modelTier": "small"}))).map(|t| t.id), Some("small"));
        assert_eq!(configured_tier(&cfg(json!({"modelTier": "standard", "vectorDim": 768}))).map(|t| t.id), Some("standard"));
        assert_eq!(configured_tier(&cfg(json!({"modelTier": "gemma2"}))).map(|t| t.id), Some("gemma2"));
        assert!(configured_tier(&cfg(json!({"modelTier": "huge"}))).is_none());
        if std::env::var_os("GMAX_GEMMA_PROFILE").is_none() && !cfg!(target_os = "macos") {
            assert_eq!(worker_refusal(&cfg(json!({"modelTier": "small"}))), None);
            assert!(worker_refusal(&cfg(json!({"modelTier": "gemma2"}))).is_some_and(|r| r.starts_with("Gemma requires Apple Silicon GPU")));
        }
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
