//! What `add` and `index` share: the ora spinner and `createIndexingSpinner`
//! (`lib/index/sync-helpers.ts`), the `ensureSetup` and `ensureGrammars`
//! checks, the full argv for a hand-off to Node, and Node's in-process
//! `initialSync` for when no daemon could be started, run by gmaxd's sync.

pub(crate) use crate::cli::hand_off;
use crate::cli::home::{global_root, shared_root};
use crate::cli::out::{is_tty, js_number, stderr};
use crate::generation::registry::{FullSyncStamp, get_project_raw, stamp_project_full_sync};
use crate::index::sync::{SyncOptions, SyncProgress, SyncResult, initial_sync, timer_line};
use crate::index::worker::{FileResult, Worker, WorkerError};
use serde_json::Value;
use std::path::{Path, PathBuf};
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

/// `os.homedir()/.gmax`, where Node keeps models and grammars.
fn models_home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".gmax")
}

const GRAMMARS: &[(&str, &str)] = &[
    ("typescript", "778025db5a8be0e70f8ccc3671e486dfeddd048c25d9e8a70c26de2e1bf6f97d"),
    ("tsx", "79e5da75ea62855a0cd67177685f0164eac87d5f630b3cbe1e0a099751ad30f8"),
    ("python", "16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47"),
    ("go", "9504573f352b20be7f2f1911754d710622aedc15afff16d5ed8fb5645681aee7"),
    ("rust", "24c89bd9252255e4aebbcbd7d2d308bd92c86dd95a130fdc80efa49577b8d738"),
    ("cpp", "174eb0deb75b2ec7881bcacda9f995648d8e683956e5c2267e69ab6dc503fcbf"),
    ("c", "83e8d7902b9d7f8c7c5cd4bd9acb5c7eb5faf42c09f85546b183964d3b5f48f9"),
    ("java", "4fdeac4ca6ca089f06c6f7e562abcac1733cd465728cc7031ebb73c2019122c4"),
    ("c_sharp", "e137386fcdfc2562a058f8048c76ab77b0663a318cb62d8026cd4d2e94944231"),
    ("ruby", "09a96427d7c72f0613ed470cd9812223fc4a91d6a9c025c0235cc6bd59ff96f4"),
    ("php", "481279390e8643a5072d86662c393961102ee97f69feaedf34082a3a88f223ec"),
    ("swift", "a27a5ac9039a3b44729f3d4da146c13ba3825725b29f043328725452156bfd83"),
    ("kotlin", "c624e7443b371c28adc5d81674e73067564c12555ebe3ed96a6c8db814b7602d"),
    ("scala", "ad2a586a7f8d0ef83b4d2d51bbb06ab1e79e509bc2c81c8accb78f25fa295f3b"),
    ("lua", "df08a1704e504c70b8dba4a3e6f8e0c99a4fb94e1b1693d2969f53141d09f0d4"),
    ("json", "d2119fb98d5912719b13f9458574f8608d2d29dfbe45f6be1f860ea1fe2a2405"),
    ("bash", "8292919c88a0f7d3fb31d0cd0253ca5a9531bc1ede82b0537f2c63dd8abe6a7a"),
];

/// Whether `ensureSetup()` and `ensureGrammars(console.log, { silent: true })`
/// would do nothing and print nothing: the directories exist, both models
/// are downloaded and every grammar is cached with its pinned hash. When
/// not, the command goes to Node, which downloads what is missing.
pub fn setup_ready() -> bool {
    let shared = shared_root();
    if ![global_root(), shared.join("models"), shared.join("grammars")].iter().all(|d| d.exists()) {
        return false;
    }
    let models = models_home().join("models");
    let tier = crate::generation::model_tier(crate::generation::DEFAULT_MODEL_TIER).expect("the default tier exists");
    let dense = tier.onnx_model.split('/').fold(models.clone(), |p, s| p.join(s)).join("onnx").join("model_quantized.onnx");
    let colbert = crate::embed::COLBERT_MODEL.split('/').fold(models, |p, s| p.join(s));
    if !dense.exists() || !colbert.exists() {
        return false;
    }
    let grammars = models_home().join("grammars");
    GRAMMARS.iter().all(|(name, sha)| {
        std::fs::read(grammars.join(format!("tree-sitter-{name}.wasm"))).is_ok_and(|bytes| {
            use sha2::Digest;
            let digest = sha2::Sha256::digest(&bytes);
            digest.iter().map(|b| format!("{b:02x}")).collect::<String>() == *sha
        })
    })
}

/// `onnxRuntimeLibrary()`: `onnxruntime-node` as `require.resolve` finds it
/// from Node's CLI entry (`GMAX_NODE_ENTRY`, else the installed
/// `dist/bin.js`), then its bundled library for this platform. Only the
/// entry's folder is read, so the entry file itself need not exist.
pub fn onnx_runtime_library() -> String {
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
    pkg.join("bin/napi-v6").join(std::env::consts::OS).join(arch).join("libonnxruntime.so.1").display().to_string()
}

/// The pool's worker as Node runs it on a host without MLX: its first
/// embedding batch warns that it falls back to ONNX.
struct PoolWorker(crate::index::worker::EmbedWorker);

static MLX_WARNED: AtomicBool = AtomicBool::new(false);

impl Worker for PoolWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        project_root: &str,
        reusable_keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        let result = self.0.process_file_until(abs_path, project_root, reusable_keys, stop)?;
        if result.records.len() > result.reused.len() && !MLX_WARNED.swap(true, Ordering::SeqCst) {
            stderr("[embed] MLX unavailable, falling back to CPU (ONNX)\n");
        }
        Ok(result)
    }
}

/// `initialSync({ projectRoot, onProgress })` in-process, with what the
/// caller stamps afterwards.
pub struct LocalSync {
    pub result: SyncResult,
    pub chunk_count: f64,
    fingerprint: Option<String>,
    rebuild_id: Option<String>,
}

/// Node's direct mode: the project's store and MetaCache under a shared
/// lease, embedded by gmaxd's ONNX embedder on the configured generation.
pub fn local_sync(root: &str, reset: bool, dry_run: bool, stop: Option<Arc<AtomicBool>>, progress: Arc<Mutex<Progress>>) -> anyhow::Result<LocalSync> {
    use crate::index::worker::EmbedWorker;
    use crate::lease::{Options, StoreLease};
    let home = global_root();
    let entry = get_project_raw(&home, root)?;
    let field = |k: &str| entry.as_ref().and_then(|e| e.get(k)).and_then(Value::as_str).map(str::to_string);
    let (fingerprint, rebuild_id) = (field("embeddingFingerprint"), field("rebuildId"));
    let mark = crate::generation::configured_mark(&home)?;
    let paths = crate::cli::project::ensure_project_paths(root);
    let options = SyncOptions {
        project_root: root.to_string(),
        reset,
        dry_run,
        stop,
        generation: crate::generation::project::ProjectGeneration::for_mark(Some(&mark)),
        generation_mark: Some(mark),
        on_progress: Some(Box::new(move |p: &SyncProgress| {
            if let Ok(mut pr) = progress.lock() {
                pr.update(p.processed as f64, p.indexed as f64, Some(&p.file_path), None);
            }
            // `getWorkerPool()` right after the scan starts spawns the pool.
            if p.file_path == "Scanning..." {
                crate::cli::embed_local::spawn_pool();
            }
        })),
        timers: true,
        ..Default::default()
    };
    std::fs::create_dir_all(&paths.lancedb_dir)?;
    let mut lease = StoreLease::acquire_shared(Options::new(&paths.lancedb_dir).role("gmax"))?;
    let outcome = (|| {
        let mut meta = crate::index::cli::open_meta(&format!("{}/meta.lmdb", paths.cache_dir))?;
        let models = models_home().join("models");
        let embedder = crate::embed::Embedder::new(&models, Path::new(&onnx_runtime_library()))?;
        let worker = PoolWorker(EmbedWorker { embedder: Arc::new(embedder) });
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let started = Instant::now();
        rt.block_on(async {
            let db = crate::write::table::WriteTable::connect(&paths.lancedb_dir).await?;
            let result = initial_sync(&db, &mut meta, &worker, &options).await?;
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
            Ok::<_, anyhow::Error>(LocalSync { result, chunk_count, fingerprint, rebuild_id })
        })
    })();
    let released = lease.release();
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
            generation: crate::generation::embedder_generation(),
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
