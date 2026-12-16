//! What `add` and `index` share: the ora spinner and `createIndexingSpinner`
//! (`lib/index/sync-helpers.ts`), the `ensureSetup` and `ensureGrammars`
//! checks, and Node's in-process `initialSync` for when no daemon could be
//! started, run by gmaxd's sync.

use crate::cli::home::global_root;
use crate::cli::out::{is_tty, js_number, stderr};
use crate::generation::registry::{FullSyncStamp, get_project_raw, stamp_project_full_sync};
use crate::index::sync::{SyncOptions, SyncProgress, SyncResult, initial_sync, timer_line};
use crate::index::worker::{FileResult, Worker, WorkerError};
use serde_json::Value;
use std::path::Path;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// An ora spinner that never animates: silent when stderr is not a TTY, as
/// `isSilent: !isTTY` makes it; on a TTY only the final symbol line.
pub struct Spinner {
    tty: bool,
}

impl Spinner {
    pub fn new() -> Self {
        Spinner { tty: is_tty(2) }
    }

    fn finish(&self, symbol: &str, color: u8, text: &str) {
        if self.tty {
            stderr(&format!("\x1b[{color}m{symbol}\x1b[39m {text}\n"));
        }
    }

    pub fn succeed(&self, text: &str) {
        self.finish("✔", 32, text);
    }

    pub fn warn(&self, text: &str) {
        self.finish("⚠", 33, text);
    }

    pub fn fail(&self, text: &str) {
        self.finish("✖", 31, text);
    }
}

/// `createIndexingSpinner(root).onProgress` off a TTY: the phase lines, then
/// a line every 100 files or 10 s.
pub struct Progress {
    root: String,
    tty: bool,
    verbose: Option<std::collections::HashSet<String>>,
    last_time: Instant,
    last_count: f64,
    /// The last `indexed` seen, for an interrupted run's message.
    pub indexed: f64,
}

impl Progress {
    pub fn new(root: &str) -> Self {
        Progress { root: root.to_string(), tty: is_tty(2), verbose: None, last_time: Instant::now(), last_count: 0.0, indexed: 0.0 }
    }

    /// `{ verbose: true }`: each new file on its own stdout line.
    pub fn verbose(mut self, on: bool) -> Self {
        self.verbose = on.then(Default::default);
        self
    }

    pub fn update(&mut self, processed: f64, indexed: f64, file_path: Option<&str>, error: Option<&str>) {
        self.indexed = indexed;
        let file = file_path.unwrap_or("");
        if ["Scanning...", "Checking index...", "Processing", "Checking for changes"].iter().any(|p| !file.is_empty() && file.starts_with(p)) {
            if !self.tty {
                stderr(&format!("[index] {file}\n"));
            }
            return;
        }
        let rel = if file.is_empty() {
            String::new()
        } else if file.starts_with(&self.root) {
            crate::walk::node_path::relative(&self.root, file)
        } else {
            file.to_string()
        };
        if let Some(seen) = &mut self.verbose
            && !file.is_empty()
            && seen.insert(file.to_string())
        {
            match error {
                Some(e) => crate::cli::out::log(&format!("  ✗ {rel} ({e})")),
                None => crate::cli::out::log(&format!("  → {rel}")),
            }
        }
        if self.tty {
            return;
        }
        if processed - self.last_count >= 100.0 || self.last_time.elapsed().as_millis() >= 10_000 {
            stderr(&format!("[index] {} files ({} indexed) {rel}\n", js_number(processed), js_number(indexed)));
            self.last_time = Instant::now();
            self.last_count = processed;
        }
    }

    /// A daemon `progress` message.
    pub fn message(&mut self, msg: &Value) {
        let n = |k: &str| msg.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let error = msg.get("error").and_then(Value::as_str).filter(|e| !e.is_empty());
        self.update(n("processed"), n("indexed"), msg.get("filePath").and_then(Value::as_str), error);
    }
}

/// Packaged builds use the manifest. Source builds use `onnxruntime-node`
/// from the grepmax package's folder (`cli::package_root`), then its bundled
/// library for this platform. A musl build loads the system's library
/// instead ([`system_onnx_runtime`]).
pub fn onnx_runtime_library() -> String {
    if cfg!(target_env = "musl") {
        return system_onnx_runtime(|p| p.is_file());
    }
    if let Some(path) = crate::assets::current().and_then(|p| p.bundled_ort()) {
        return path.display().to_string();
    }
    let pkg = crate::assets::root().join("node_modules/onnxruntime-node");
    let (os, arch, file) = onnx_runtime_file(std::env::consts::OS, std::env::consts::ARCH);
    pkg.join("bin").join("napi-v6").join(os).join(arch).join(file).display().to_string()
}

/// `bin/napi-v6/<process.platform>/<process.arch>/<library>` as
/// `onnxruntime-node` ships it for a Rust target's OS and arch.
fn onnx_runtime_file<'a>(os: &'a str, arch: &'a str) -> (&'a str, &'a str, &'static str) {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    match os {
        "windows" => ("win32", arch, "onnxruntime.dll"),
        "macos" => ("darwin", arch, "libonnxruntime.1.dylib"),
        other => (other, arch, "libonnxruntime.so.1"),
    }
}

/// The system library folders a musl build looks in for ONNX Runtime.
const SYSTEM_LIBRARY_DIRS: [&str; 3] = ["/usr/lib", "/usr/local/lib", "/lib"];

/// onnxruntime-node ships no musl library, so a musl build loads Alpine's
/// `onnxruntime` package: `libonnxruntime.so.1` in the first system library
/// folder that has it, else where that package puts it.
fn system_onnx_runtime(exists: impl Fn(&Path) -> bool) -> String {
    let file = "libonnxruntime.so.1";
    SYSTEM_LIBRARY_DIRS
        .iter()
        .map(|d| Path::new(d).join(file))
        .find(|p| exists(p))
        .unwrap_or_else(|| Path::new(SYSTEM_LIBRARY_DIRS[0]).join(file))
        .display()
        .to_string()
}

/// Report a missing system or bundled runtime only to embedding consumers.
pub fn onnx_runtime_missing() -> Option<String> {
    if let Some(payload) = crate::assets::current() && let Some(path) = payload.bundled_ort() {
        return (!path.is_file()).then(|| format!("ONNX Runtime is missing at {}. {}", path.display(), payload.installation().repair()));
    }
    if !cfg!(target_env = "musl") {
        return None;
    }
    let lib = onnx_runtime_library();
    (!Path::new(&lib).is_file()).then(|| missing_line(&lib))
}

fn missing_line(lib: &str) -> String {
    format!("ONNX Runtime is missing at {lib}. Install it with: apk add onnxruntime")
}

/// The pool's worker as Node runs it: with an embed mode other than `cpu`
/// it asks the MLX sidecar first (`backend`), and the first batch the
/// sidecar does not answer, every batch in `cpu` mode, warns once that it
/// falls back to ONNX. On the gemma2 tier the sidecar embeds each row with
/// its file's title and nothing falls back (`index::worker::process_mlx`).
/// A worker that throws at start (`start_error`: the gemma2 tier off its
/// profile) loads no model and fails each file as the pool fails the task
/// its exit takes (`embed_local::crashed_task`).
struct PoolWorker {
    worker: Option<crate::index::worker::EmbedWorker>,
    backend: Option<crate::embed::mlx::Backend>,
    start_error: Option<&'static str>,
    /// The tier's ONNX weights are missing ([`crate::cli::embed_local::dense_model_missing`]).
    missing_model: Option<String>,
    /// `WORKER_THREADS` above 1: the syncer has more files waiting in the
    /// pool when a worker exits.
    queued: bool,
}

static MLX_WARNED: AtomicBool = AtomicBool::new(false);

impl Worker for PoolWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        if let (None, Some(missing)) = (self.start_error, &self.missing_model) {
            if !MLX_WARNED.swap(true, Ordering::SeqCst) {
                stderr("[embed] MLX unavailable, falling back to CPU (ONNX)\n");
            }
            return Err(WorkerError::Failed(missing.clone()));
        }
        let worker = match (&self.worker, self.start_error) {
            (Some(worker), None) => worker,
            (_, error) => {
                let (lines, failed) = crate::cli::embed_local::crashed_task(error.unwrap_or_default(), self.queued);
                for line in lines {
                    stderr(&format!("{line}\n"));
                }
                return Err(WorkerError::Failed(failed.into()));
            }
        };
        if let Some(backend) = &self.backend {
            let client = &crate::cli::embed_local::WORKER;
            return crate::index::worker::process_mlx(&worker.embedder, abs_path, project_root, reusable_keys, stop, client, backend, &MLX_WARNED);
        }
        let result = worker.process_file_until(abs_path, project_root, reusable_keys, stop)?;
        if result.records.len() > result.reused.len() && !MLX_WARNED.swap(true, Ordering::SeqCst) {
            stderr("[embed] MLX unavailable, falling back to CPU (ONNX)\n");
        }
        Ok(result)
    }
}

/// The CLI process's own MLX state, which the syncer's preflight asks.
static PREFLIGHT: crate::embed::mlx::Client = crate::embed::mlx::Client::new();

/// `initialSync({ projectRoot, onProgress })` in-process, with what the
/// caller stamps afterwards.
pub struct LocalSync {
    pub result: SyncResult,
    pub chunk_count: f64,
    fingerprint: Option<String>,
    rebuild_id: Option<String>,
    /// The generation the rows were embedded at, which the stamp records.
    generation: crate::generation::Generation,
}

/// Node's direct mode: the project's store and MetaCache under a shared
/// lease (none on a dry run), embedded on the configured generation at the
/// configured table width: the `small` or `standard` tier's own model on
/// ONNX, the sidecar first for an embed mode other than `cpu`, and the
/// gemma2 tier on the sidecar alone ([`PoolWorker`]).
pub fn local_sync(root: &str, reset: bool, dry_run: bool, stop: Option<Arc<AtomicBool>>, progress: Arc<Mutex<Progress>>) -> anyhow::Result<LocalSync> {
    use crate::index::worker::EmbedWorker;
    use crate::lease::{Options, StoreLease};
    let home = global_root();
    let entry = get_project_raw(&home, root)?;
    let field = |k: &str| entry.as_ref().and_then(|e| e.get(k)).and_then(Value::as_str).map(str::to_string);
    let (fingerprint, rebuild_id) = (field("embeddingFingerprint"), field("rebuildId"));
    let config = crate::generation::config::read_global_config(&home);
    let generation = crate::cli::embed_local::sync_generation(&config).unwrap_or_else(crate::generation::embedder_generation);
    let mark = crate::generation::configured_mark_for(&home, &generation)?;
    let vector_dim = crate::cli::embed_local::table_dim(&config);
    let paths = crate::cli::project::ensure_project_paths(root);
    let options = SyncOptions {
        project_root: root.to_string(),
        reset,
        dry_run,
        stop,
        generation: Some(crate::generation::project::ProjectGeneration { home: crate::generation::default_home(), generation: generation.clone() }),
        generation_mark: Some(mark),
        on_progress: Some(Box::new(move |p: &SyncProgress| {
            if let Ok(mut pr) = progress.lock() {
                pr.update(p.processed as f64, p.indexed as f64, Some(&p.file_path), None);
            }
        })),
        // `getWorkerPool()` right after the scan starts spawns the pool, or
        // throws when daemon startup is denied.
        start_pool: Some(Box::new(|| match crate::cli::embed_local::spawn_denied() {
            Some(denied) => Err(anyhow::anyhow!(denied)),
            None => {
                crate::cli::embed_local::spawn_pool();
                // Only stock Granite generations can fall back to ONNX.
                // Gemma and custom MLX models must keep their own identity.
                if let Some(backend) = crate::cli::embed_local::global_dense_backend()
                    && backend.mode != "cpu"
                    && backend.onnx_fallback()
                    && !PREFLIGHT.is_up(&backend)
                {
                    stderr("[index] WARNING: MLX embed server not running \u{2014} using CPU embeddings (slower)\n");
                }
                Ok(())
            }
        })),
        timers: true,
        ..Default::default()
    };
    // `initialSync` refuses a stale generation before it takes any lease.
    crate::generation::project::ProjectGeneration { home: crate::generation::default_home(), generation: generation.clone() }.sync_target(root)?;
    std::fs::create_dir_all(&paths.lancedb_dir)?;
    // A dry run writes nothing, and Node's takes no lease.
    let mut lease = if dry_run { None } else { Some(StoreLease::acquire_shared(Options::new(&paths.lancedb_dir).role("gmax"))?) };
    let outcome = (|| {
        let meta_path = crate::walk::node_path::join(&paths.cache_dir, "meta.lmdb");
        // A dry run reads Node's no-op MetaCache, and a quarantined run opens
        // it read-only and stops when the pool is denied (`start_pool`).
        let mut noop = crate::index::meta_port::MemoryMeta::new();
        let mut lmdb = if dry_run { None } else { Some(crate::index::cli::open_meta(&meta_path).or_else(|e| {
            if crate::cli::ipc::daemon_start_denied_reason().is_some() {
                crate::meta::MetaCache::open(Path::new(&crate::walk::node_path::resolve(&meta_path)), true)
            } else {
                Err(e)
            }
        })?) };
        let meta: &mut dyn crate::index::meta_port::MetaStore = match lmdb.as_mut() {
            Some(m) => m,
            None => &mut noop,
        };
        let threads = crate::embed::onnx_threads(std::env::var("GMAX_ONNX_THREADS").ok().as_deref());
        // A worker that throws at start loads nothing in Node's process.
        let start_error = crate::cli::embed_local::worker_start_error(&config);
        let missing_model = crate::cli::embed_local::dense_model_missing(&config);
        let worker = PoolWorker {
            worker: match (start_error, &missing_model) {
                (None, None) => Some(EmbedWorker { embedder: crate::cli::embed_local::shared_embedder(threads)? }),
                _ => None,
            },
            missing_model,
            backend: crate::cli::embed_local::global_dense_backend(),
            start_error,
            queued: crate::daemon::commands::projects::host::workers(&home).setting["value"].as_f64().is_some_and(|w| w >= 2.0),
        };
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let started = Instant::now();
        rt.block_on(async {
            let mut db = crate::write::table::WriteTable::connect(&paths.lancedb_dir).await?;
            db.vector_dim = vector_dim;
            let result = initial_sync(&db, meta, &worker, &options).await?;
            if !dry_run && (result.indexed > 0 || result.stale > 0 || result.final_policy_deletes > 0) {
                let fts = Instant::now();
                record_skipped_maintenance(&paths.lancedb_dir);
                stderr(&format!("{}\n", timer_line("FTS", fts)));
            }
            stderr(&format!("{}\n", timer_line("Total", started)));
            let prefix = if root.ends_with('/') { root.to_string() } else { format!("{root}/") };
            let chunk_count = if result.degraded || dry_run {
                0.0
            } else {
                let table = db.ensure_table().await?;
                table.count_rows(Some(crate::write::table::path_starts_with(&prefix))).await? as f64
            };
            Ok::<_, anyhow::Error>(LocalSync { result, chunk_count, fingerprint, rebuild_id, generation })
        })
    })();
    let released = lease.as_mut().map_or(Ok(()), |l| l.release());
    let synced = outcome?;
    released?;
    Ok(synced)
}

/// `vectorDb.runMaintenance({ force: true })` with full-table maintenance
/// contained, as it always is: the containment receipt and the skipped
/// result's log line.
fn record_skipped_maintenance(lancedb_dir: &str) {
    use crate::daemon::commands::projects::host;
    let reason = host::record_maintenance_containment(Path::new(lancedb_dir));
    let result = host::skipped_compaction(&reason, crate::maint::host::now_ms());
    stderr(&format!("[vectordb] Compaction result: {}\n", crate::cli::out::json_stringify(&result)));
}

/// `stampProjectFullSync` after a full in-process sync.
pub fn stamp(root: &str, name: &str, synced: &LocalSync, chunker_version: f64) -> anyhow::Result<()> {
    let home = global_root();
    let embed_mode = crate::walk::config::read_global_config(&home).get("embedMode").and_then(Value::as_str).unwrap_or("cpu").to_string();
    stamp_project_full_sync(
        &home,
        &FullSyncStamp {
            root: root.to_string(),
            name: Some(name.to_string()),
            generation: synced.generation.clone(),
            embed_mode,
            chunk_count: synced.chunk_count,
            chunker_version,
            indexed_at: None,
            expected_fingerprint: Some(synced.fingerprint.clone()),
            expected_rebuild_id: Some(synced.rebuild_id.clone()),
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{missing_line, onnx_runtime_file, system_onnx_runtime};
    use std::path::Path;

    #[test]
    fn onnx_runtime_names_each_platforms_library() {
        assert_eq!(onnx_runtime_file("linux", "x86_64"), ("linux", "x64", "libonnxruntime.so.1"));
        assert_eq!(onnx_runtime_file("windows", "x86_64"), ("win32", "x64", "onnxruntime.dll"));
        assert_eq!(onnx_runtime_file("macos", "aarch64"), ("darwin", "arm64", "libonnxruntime.1.dylib"));
    }

    #[test]
    fn musl_loads_the_first_system_onnx_runtime_and_names_apk_when_none() {
        assert_eq!(system_onnx_runtime(|p| p == Path::new("/usr/lib/libonnxruntime.so.1")), "/usr/lib/libonnxruntime.so.1");
        assert_eq!(system_onnx_runtime(|p| p.starts_with("/usr/local")), "/usr/local/lib/libonnxruntime.so.1");
        assert_eq!(system_onnx_runtime(|p| p.starts_with("/lib")), "/lib/libonnxruntime.so.1");
        let missing = system_onnx_runtime(|_| false);
        assert_eq!(missing, "/usr/lib/libonnxruntime.so.1");
        assert_eq!(missing_line(&missing), "ONNX Runtime is missing at /usr/lib/libonnxruntime.so.1. Install it with: apk add onnxruntime");
    }
}
