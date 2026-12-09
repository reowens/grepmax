//! `initial_sync` with a stand-in worker that panics on 1 file: the panic
//! fails that file and the run goes on, as Node's throw does.

use super::*;
use crate::index::meta_port::MemoryMeta;
use crate::index::worker::{FileResult, read_and_chunk};
use crate::write::rows::{Embedding, prepare_records};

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
    let options = SyncOptions { project_root: root.clone(), reset: false, generation_mark: None };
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
