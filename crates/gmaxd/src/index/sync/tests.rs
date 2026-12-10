//! `initial_sync` with a stand-in worker that panics on 1 file: the panic
//! fails that file and the run goes on, as Node's throw does.

use super::*;
use crate::index::meta_port::MemoryMeta;
use crate::index::worker::{FileResult, read_and_chunk};
use crate::write::rows::{Embedding, prepare_records};
use serde_json::json;

struct PanicWorker;

impl Worker for PanicWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        root: &str,
        _keys: Option<&HashSet<String>>,
        _stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        if abs_path.ends_with("/bad.ts") {
            panic!("a post-chunk step failed");
        }
        let (hash, mtime_ms, size, rows) = read_and_chunk(abs_path, root)?;
        let rows = rows.unwrap_or_default();
        let mut records = prepare_records(abs_path, &hash, rows);
        for r in &mut records {
            r.embedding = Embedding {
                vector: vec![0.5; crate::embed::VECTOR_DIM],
                colbert: vec![1, 2, 3, 4],
                colbert_scale: 0.5,
                pooled_colbert_48d: Some(vec![0.25; 48]),
                doc_token_ids: Some(vec![101, 102]),
            };
        }
        Ok(FileResult { hash, mtime_ms, size, should_delete: false, records, reused: vec![] })
    }
}

#[test]
fn a_panicking_worker_step_fails_only_its_file() {
    let base = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-sync-panic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.to_string_lossy().into_owned();
    std::fs::write(format!("{root}/good.ts"), "export function good(): number {\n  return 1;\n}\n").unwrap();
    std::fs::write(format!("{root}/bad.ts"), "export function bad(): number {\n  return 2;\n}\n").unwrap();
    let store = dir.join("store").to_string_lossy().into_owned();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let mut meta = MemoryMeta::new();
    let options = SyncOptions { project_root: root.clone(), ..Default::default() };
    let (result, paths) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let result = initial_sync(&db, &mut meta, &PanicWorker, &options).await.unwrap();
        let paths = distinct_paths_for_prefix(&db, &root).await.unwrap();
        (result, paths)
    });
    assert_eq!(result.failed_files, 1, "{result:?}");
    assert!(result.degraded);
    assert_eq!(paths.into_iter().collect::<Vec<_>>(), vec![format!("{root}/good.ts")]);
    assert!(meta.get(&format!("{root}/good.ts")).is_some());
    assert!(meta.get(&format!("{root}/bad.ts")).is_none());
}

fn scratch(name: &str) -> (std::path::PathBuf, String, String) {
    let base = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-sync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.to_string_lossy().into_owned();
    let store = dir.join("store").to_string_lossy().into_owned();
    (dir, root, store)
}

fn write_ts(root: &str, name: &str) {
    std::fs::write(format!("{root}/{name}.ts"), format!("export function {name}(): number {{\n  return 1;\n}}\n")).unwrap();
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

/// A registry in `dir` holding `root` on the small tier, with `extra` merged.
fn registry(dir: &std::path::Path, root: &str, extra: Value) -> ProjectGeneration {
    let g = ProjectGeneration::embedder(dir.join("gmax-home"));
    let i = &g.generation.identity;
    let mut entry = json!({
        "root": root, "name": "repo", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu",
        "lastIndexed": "2026-12-09T00:00:00.000Z", "status": "indexed", "chunkerVersion": 7,
        "embedModel": i.onnx_model, "mlxModel": i.mlx_model, "colbertModel": i.colbert_model,
        "onnxProfile": i.onnx_profile, "embeddingFingerprint": g.generation.fingerprint,
    });
    for (k, v) in extra.as_object().unwrap() {
        entry[k] = v.clone();
    }
    std::fs::create_dir_all(&g.home).unwrap();
    std::fs::write(g.home.join("projects.json"), json!([entry]).to_string()).unwrap();
    g
}

#[test]
fn a_stale_project_is_refused_before_anything_is_written() {
    let (dir, root, store) = scratch("stale");
    write_ts(&root, "one");
    // The standard tier's own models: a valid entry on another vector size.
    let standard = crate::generation::resolve_generation(json!({"modelTier": "standard"}).as_object().unwrap()).unwrap();
    let i = &standard.identity;
    let g = registry(
        &dir,
        &root,
        json!({
            "modelTier": "standard", "vectorDim": 768, "embedModel": i.onnx_model, "mlxModel": i.mlx_model,
            "embeddingFingerprint": standard.fingerprint,
        }),
    );
    let mut meta = MemoryMeta::new();
    let options = SyncOptions { project_root: root.clone(), generation_mark: Some(g.mark()), generation: Some(g), ..Default::default() };
    let err = runtime().block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        initial_sync(&db, &mut meta, &PanicWorker, &options).await.unwrap_err()
    });
    assert_eq!(err.to_string(), crate::generation::project::STALE_REFUSAL);
    assert!(meta.keys_with_prefix("").is_empty());
}

#[test]
fn a_migrating_project_reembeds_every_file_off_its_mark() {
    let (dir, root, store) = scratch("migrate");
    write_ts(&root, "one");
    write_ts(&root, "two");
    let rt = runtime();
    let sync = |meta: &mut MemoryMeta, options: &SyncOptions| {
        rt.block_on(async {
            let db = WriteTable::connect(&store).await.unwrap();
            initial_sync(&db, meta, &PanicWorker, options).await.unwrap()
        })
    };
    let mut meta = MemoryMeta::new();
    let old = SyncOptions { project_root: root.clone(), generation_mark: Some("old/chunker-6".into()), ..Default::default() };
    assert_eq!(sync(&mut meta, &old).indexed, 2);

    // Without the registry the new mark changes nothing: both are cache hits.
    let g = registry(&dir, &root, json!({"chunkerVersion": 6}));
    let unread = SyncOptions { project_root: root.clone(), generation_mark: Some(g.mark()), ..Default::default() };
    let r = sync(&mut meta, &unread);
    assert_eq!((r.indexed, r.cache_hits), (0, 2), "{r:?}");
    assert_eq!(meta.get(&format!("{root}/one.ts")).unwrap().generation.as_deref(), Some("old/chunker-6"));

    // With it, the project migrates: every file not on the target is re-embedded.
    let mark = g.mark();
    let migrating =
        SyncOptions { project_root: root.clone(), generation_mark: Some(mark.clone()), generation: Some(g), ..Default::default() };
    let r = sync(&mut meta, &migrating);
    assert_eq!((r.indexed, r.cache_hits), (2, 0), "{r:?}");
    for name in ["one", "two"] {
        assert_eq!(meta.get(&format!("{root}/{name}.ts")).unwrap().generation.as_deref(), Some(mark.as_str()));
    }
    // Once on the mark they are current again.
    let r = sync(&mut meta, &migrating);
    assert_eq!((r.indexed, r.cache_hits), (0, 2), "{r:?}");
}

#[test]
fn a_stop_ends_the_run_aborted_and_skips_the_cleanup() {
    let (_dir, root, store) = scratch("stop");
    write_ts(&root, "a");
    write_ts(&root, "gone");
    let rt = runtime();
    let mut meta = MemoryMeta::new();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let progress = {
        let seen = seen.clone();
        move |p: &SyncProgress| seen.lock().unwrap().push(format!("{} {} {}", p.processed, p.indexed, p.file_path))
    };
    let first = SyncOptions { project_root: root.clone(), on_progress: Some(Box::new(progress)), ..Default::default() };
    rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        initial_sync(&db, &mut meta, &PanicWorker, &first).await.unwrap()
    });
    assert_eq!(
        *seen.lock().unwrap(),
        vec!["0 0 Scanning...", "1 1 a.ts", "2 2 gone.ts", "2 2 Creating FTS index..."]
    );

    // The stop is set at the first file's progress; the deleted file's rows
    // stay, since an aborted run skips the stale cleanup.
    std::fs::remove_file(format!("{root}/gone.ts")).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let progress = {
        let (seen, stop) = (seen.clone(), stop.clone());
        move |p: &SyncProgress| {
            seen.lock().unwrap().push(p.file_path.clone());
            if p.file_path == "a.ts" {
                stop.store(true, Ordering::SeqCst);
            }
        }
    };
    let second = SyncOptions {
        project_root: root.clone(),
        on_progress: Some(Box::new(progress)),
        stop: Some(stop.clone()),
        ..Default::default()
    };
    let (err, paths) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let err = initial_sync(&db, &mut meta, &PanicWorker, &second).await.unwrap_err();
        (err, distinct_paths_for_prefix(&db, &root).await.unwrap())
    });
    assert!(err.is::<SyncAborted>(), "{err:#}");
    assert_eq!(err.to_string(), "Aborted");
    assert_eq!(*seen.lock().unwrap(), vec!["Scanning...", "a.ts"]);
    assert!(paths.contains(&format!("{root}/gone.ts")));
    assert!(meta.get(&format!("{root}/gone.ts")).is_some());

    // A stop set before the run ends it the same way.
    let stopped = SyncOptions { project_root: root.clone(), stop: Some(stop), ..Default::default() };
    let err = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        initial_sync(&db, &mut meta, &PanicWorker, &stopped).await.unwrap_err()
    });
    assert!(err.is::<SyncAborted>());
}

#[test]
fn a_dry_run_counts_as_a_sync_would_and_writes_nothing() {
    let (_dir, root, store) = scratch("dry");
    write_ts(&root, "one");
    write_ts(&root, "two");
    let rt = runtime();
    let mut meta = MemoryMeta::new();
    let dry = SyncOptions { project_root: root.clone(), dry_run: true, ..Default::default() };
    let wet = SyncOptions { project_root: root.clone(), ..Default::default() };
    let (first, rows_after_first, real, second) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let first = initial_sync(&db, &mut meta, &PanicWorker, &dry).await.unwrap();
        let rows_after_first = distinct_paths_for_prefix(&db, &root).await.unwrap().len();
        let real = initial_sync(&db, &mut meta, &PanicWorker, &wet).await.unwrap();
        std::fs::remove_file(format!("{root}/two.ts")).unwrap();
        write_ts(&root, "three");
        let second = initial_sync(&db, &mut meta, &PanicWorker, &dry).await.unwrap();
        (first, rows_after_first, real, second)
    });
    assert_eq!((first.processed, first.indexed, first.cache_hits), (2, 2, 0), "{first:?}");
    assert_eq!(rows_after_first, 0);
    assert_eq!((real.processed, real.indexed), (2, 2));
    // The cached file is a hit, the new one counts as indexed, and the
    // deleted one is neither stale-cleaned nor dropped from the cache.
    assert_eq!((second.processed, second.indexed, second.cache_hits, second.stale), (2, 1, 1, 0), "{second:?}");
    assert!(meta.get(&format!("{root}/two.ts")).is_some());
    assert!(meta.get(&format!("{root}/three.ts")).is_none());
}

/// [`PanicWorker`] behind a pool's gate, each file held `hold` long; it
/// records the most files it ran at once, and sets `stop_at`'s flag when
/// that file starts.
struct GatedWorker {
    gate: crate::index::pool::Pool<()>,
    hold: std::time::Duration,
    running: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    stop_at: Option<(String, Arc<AtomicBool>)>,
}

impl GatedWorker {
    fn new(gate: f64, hold_ms: u64) -> Self {
        let limits = crate::index::pool::Limits {
            window: 4,
            max_workers: 4,
            gate,
            threads: 2,
            scale_up_wait: std::time::Duration::ZERO,
        };
        GatedWorker {
            gate: crate::index::pool::Pool::new(Arc::new(()), limits, Box::new(|| Ok(()))),
            hold: std::time::Duration::from_millis(hold_ms),
            running: Default::default(),
            peak: Default::default(),
            stop_at: None,
        }
    }
}

impl Worker for GatedWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        root: &str,
        keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        let Some(_set) = self.gate.acquire(stop).unwrap() else {
            return Err(WorkerError::Failed("Aborted".into()));
        };
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        if let Some((path, flag)) = &self.stop_at
            && abs_path.ends_with(path.as_str())
        {
            flag.store(true, Ordering::SeqCst);
        }
        std::thread::sleep(self.hold);
        self.running.fetch_sub(1, Ordering::SeqCst);
        if stop() {
            return Err(WorkerError::Failed("The operation was aborted".into()));
        }
        PanicWorker.process_file_until(abs_path, root, keys, stop)
    }
}

fn recorder() -> (Arc<std::sync::Mutex<Vec<String>>>, Box<dyn Fn(&SyncProgress) + Send + Sync>) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let s = seen.clone();
    (seen, Box::new(move |p: &SyncProgress| s.lock().unwrap().push(format!("{} {} {}", p.processed, p.indexed, p.file_path))))
}

#[test]
fn one_file_at_a_time_shared_runs_as_the_inline_sync() {
    let (_dir, root, store) = scratch("shared-one");
    for name in ["a", "b", "c", "d"] {
        write_ts(&root, name);
    }
    std::fs::write(format!("{root}/bad.ts"), "export function bad(): number {\n  return 2;\n}\n").unwrap();
    let rt = runtime();
    let run = |shared: bool| {
        let (seen, progress) = recorder();
        let mut meta = MemoryMeta::new();
        let options = SyncOptions { project_root: root.clone(), on_progress: Some(progress), concurrency: 1, ..Default::default() };
        let store = format!("{store}-{shared}");
        let (result, paths) = rt.block_on(async {
            let db = WriteTable::connect(&store).await.unwrap();
            let result = if shared {
                initial_sync_shared(&db, &mut meta, Arc::new(PanicWorker), &options).await.unwrap()
            } else {
                initial_sync(&db, &mut meta, &PanicWorker, &options).await.unwrap()
            };
            (result, distinct_paths_for_prefix(&db, &root).await.unwrap())
        });
        let seen = seen.lock().unwrap().clone();
        (format!("{result:?}"), seen, paths, meta.keys_with_prefix(""))
    };
    let inline = run(false);
    let shared = run(true);
    assert_eq!(inline, shared);
    assert!(inline.0.contains("failed_files: 1"), "{}", inline.0);
}

#[test]
fn the_gate_bounds_the_files_in_flight_and_every_file_lands() {
    let (_dir, root, store) = scratch("shared-gate");
    let names: Vec<String> = (0..12).map(|i| format!("f{i}")).collect();
    for n in &names {
        write_ts(&root, n);
    }
    let rt = runtime();
    let worker = Arc::new(GatedWorker::new(3.0, 40));
    let mut meta = MemoryMeta::new();
    let options = SyncOptions { project_root: root.clone(), concurrency: 4, ..Default::default() };
    let (result, paths) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let result = initial_sync_shared(&db, &mut meta, worker.clone(), &options).await.unwrap();
        (result, distinct_paths_for_prefix(&db, &root).await.unwrap())
    });
    assert_eq!((result.processed, result.indexed, result.failed_files, result.flushes), (12, 12, 0, 1), "{result:?}");
    assert_eq!(worker.peak.load(Ordering::SeqCst), 3);
    assert_eq!(worker.gate.peak(), 3);
    let mut want: Vec<String> = names.iter().map(|n| format!("{root}/{n}.ts")).collect();
    want.sort();
    let mut got: Vec<String> = paths.into_iter().collect();
    got.sort();
    assert_eq!(got, want);
    assert_eq!(meta.keys_with_prefix("").len(), 12);

    // A window of 2 never runs more than 2, whatever the gate.
    let worker = Arc::new(GatedWorker::new(3.0, 20));
    for n in &names {
        std::fs::write(format!("{root}/{n}.ts"), format!("export const {n} = 2;\n")).unwrap();
    }
    let options = SyncOptions { project_root: root.clone(), concurrency: 2, ..Default::default() };
    let result = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        initial_sync_shared(&db, &mut meta, worker.clone(), &options).await.unwrap()
    });
    assert_eq!((result.processed, result.indexed), (12, 12), "{result:?}");
    assert_eq!(worker.peak.load(Ordering::SeqCst), 2);
}

#[test]
fn a_stop_with_files_in_flight_writes_none_of_them() {
    let (_dir, root, store) = scratch("shared-stop");
    let names: Vec<String> = (0..9).map(|i| format!("f{i}")).collect();
    for n in &names {
        write_ts(&root, n);
    }
    let rt = runtime();
    let stop = Arc::new(AtomicBool::new(false));
    let mut gated = GatedWorker::new(3.0, 60);
    gated.stop_at = Some(("/f4.ts".into(), stop.clone()));
    let worker = Arc::new(gated);
    let (seen, progress) = recorder();
    let mut meta = MemoryMeta::new();
    let options = SyncOptions {
        project_root: root.clone(),
        concurrency: 4,
        stop: Some(stop),
        on_progress: Some(progress),
        ..Default::default()
    };
    let (err, paths) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let err = initial_sync_shared(&db, &mut meta, worker.clone(), &options).await.unwrap_err();
        (err, distinct_paths_for_prefix(&db, &root).await.unwrap())
    });
    assert!(err.is::<SyncAborted>(), "{err:#}");
    assert!(paths.is_empty());
    assert!(meta.keys_with_prefix("").is_empty());
    // f4 started with 2 others in flight; none of the 3 is counted, and no
    // file after them was reached.
    let seen = seen.lock().unwrap().clone();
    assert!(!seen.iter().any(|l| l.ends_with("f4.ts")), "{seen:?}");
    assert!(seen.len() <= 5, "{seen:?}");
}

#[test]
fn a_panicking_worker_step_fails_only_its_file_in_flight() {
    let (_dir, root, store) = scratch("shared-panic");
    for name in ["a", "b", "c", "bad"] {
        write_ts(&root, name);
    }
    let rt = runtime();
    let mut meta = MemoryMeta::new();
    let options = SyncOptions { project_root: root.clone(), concurrency: 3, ..Default::default() };
    let (result, paths) = rt.block_on(async {
        let db = WriteTable::connect(&store).await.unwrap();
        let result = initial_sync_shared(&db, &mut meta, Arc::new(PanicWorker), &options).await.unwrap();
        (result, distinct_paths_for_prefix(&db, &root).await.unwrap())
    });
    assert_eq!((result.failed_files, result.indexed), (1, 3), "{result:?}");
    assert_eq!(paths.len(), 3);
    assert!(meta.get(&format!("{root}/bad.ts")).is_none());
}
