//! The processor against a temporary store and an in-memory MetaCache, with a
//! stand-in worker: real reads and chunking, and an embedding made from each
//! row's text so no model is loaded. These are the processor's only checks;
//! no Node comparison covers it yet.

use super::*;
use crate::embed::reuse_key;
use crate::index::meta_port::MemoryMeta;
use crate::index::worker::{FileResult, read_and_chunk};
use crate::write::rows::{Embedding, prepare_records};
use crate::meta::MetaCache;
use crate::walk::watch::cli::Visit;
use crate::walk::watch::control::{AbortReason, system_clock};
use std::cell::Cell;
use std::sync::Arc;

#[derive(Default)]
struct StubWorker {
    embedded: Cell<usize>,
    /// After this many rows are embedded, the control is aborted with the
    /// watchdog's reason, as its deadline passing mid-file would.
    abort_after: RefCell<Option<(usize, Arc<BatchControl>)>>,
}

fn fake_embedding(text: &str) -> Embedding {
    let digest = crate::chunk::sha256_hex(text.as_bytes());
    let seed = digest.as_bytes();
    let vector = (0..crate::embed::VECTOR_DIM).map(|i| seed[i % seed.len()] as f32 / 255.0).collect();
    Embedding {
        vector,
        colbert: seed[..8].to_vec(),
        colbert_scale: 0.5,
        pooled_colbert_48d: Some((0..48).map(|i| seed[i % seed.len()] as f32).collect()),
        doc_token_ids: Some(vec![101, 2, 102]),
    }
}

impl Worker for StubWorker {
    fn process_file_until(
        &self,
        abs_path: &str,
        root: &str,
        keys: Option<&HashSet<String>>,
        stop: &dyn Fn() -> bool,
    ) -> Result<FileResult, WorkerError> {
        let (hash, mtime_ms, size, rows) = read_and_chunk(abs_path, root)?;
        let Some(rows) = rows else {
            return Ok(FileResult { hash, mtime_ms, size, should_delete: true, records: vec![], reused: vec![] });
        };
        let mut reused = Vec::new();
        let texts: Vec<String> = rows.iter().map(|r| r.content.clone()).collect();
        let mut records = prepare_records(abs_path, &hash, rows);
        for (i, (r, text)) in records.iter_mut().zip(texts).enumerate() {
            let key = reuse_key(&text);
            if keys.is_some_and(|k| k.contains(&key)) {
                reused.push((i, key));
            } else {
                if stop() {
                    return Err(WorkerError::Failed("AbortError: This operation was aborted".into()));
                }
                r.embedding = fake_embedding(&text);
                self.embedded.set(self.embedded.get() + 1);
                if let Some((n, control)) = self.abort_after.borrow().as_ref()
                    && self.embedded.get() == *n
                {
                    control.abort_with(AbortReason::WatchdogExpired);
                }
            }
        }
        Ok(FileResult { hash, mtime_ms, size, should_delete: false, records, reused })
    }
}

fn setup(name: &str) -> (String, String, IndexProcessor<StubWorker>) {
    setup_with(name, |_| Box::new(MemoryMeta::new()))
}

fn setup_with(name: &str, meta: impl FnOnce(&std::path::Path) -> Box<dyn MetaStore>) -> (String, String, IndexProcessor<StubWorker>) {
    let dir = std::env::temp_dir().join(format!("gmaxd-index-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.to_string_lossy().into_owned();
    let store = dir.join("store").to_string_lossy().into_owned();
    let policy = Rc::new(ProjectFilePolicy::new(&root));
    let meta = meta(&dir);
    let p = IndexProcessor::new(policy, &store, StubWorker::default(), meta, None, Some("g/chunker-7".into())).unwrap();
    (root, store, p)
}

/// Each stored row of the path as (id, start_line, content).
fn stored(p: &IndexProcessor<StubWorker>, path: &str) -> Vec<(String, i64, String)> {
    let rows = p.block_on(p.table().get_stored_rows(path)).unwrap();
    let mut out: Vec<(String, i64, String)> = rows
        .rows
        .iter()
        .map(|r| (r.id.clone(), r.position.start_line, r.key.clone()))
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

fn commit(p: &mut IndexProcessor<StubWorker>, path: &str, outcome: FileOutcome<PendingMeta>) {
    match outcome {
        FileOutcome::Updated { meta, replace, .. } => {
            let deletes = if replace { vec![path.to_string()] } else { vec![] };
            p.write(&deletes, &[(path.to_string(), meta, replace)], &[]).unwrap();
        }
        FileOutcome::PureDelete => p.write(&[path.to_string()], &[], &[path.to_string()]).unwrap(),
        other => panic!("{other:?}"),
    }
}

const FIRST: &str = "export function alpha(a: number): number {\n  return a + 1;\n}\n\nexport function beta(b: string): string {\n  return b.trim();\n}\n";

#[test]
fn indexes_reuses_and_deletes() {
    let (root, _store, mut p) = setup("cycle");
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();

    let first = p.process_one(&file, FileEvent::Change, false, false);
    assert!(matches!(first, FileOutcome::Updated { replace: true, reindexed: true, .. }), "{first:?}");
    commit(&mut p, &file, first);
    let before = stored(&p, &file);
    assert!(!before.is_empty());
    let entry = p.meta().get(&file).unwrap();
    assert_eq!((entry.has_vectors, entry.hash_version, entry.generation.as_deref()), (Some(true), Some(1), Some("g/chunker-7")));
    let embedded = p.worker.embedded.get();

    // Unchanged on disk: nothing to do.
    assert!(matches!(p.process_one(&file, FileEvent::Change, false, false), FileOutcome::Unchanged));

    // An mtime touch with equal content takes the fast path.
    let f = std::fs::File::options().write(true).open(&file).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    drop(f);
    match p.process_one(&file, FileEvent::Change, false, false) {
        FileOutcome::Updated { meta, replace: false, reindexed: false } => {
            assert!(meta.rows.borrow().is_none());
            p.write(&[], &[(file.clone(), meta, false)], &[]).unwrap();
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(p.worker.embedded.get(), embedded);

    // An edit below both functions: their embeddings are reused and the rows
    // that did not move stay. (Without an id index a moved row cannot be
    // patched and is written anew, as in Node.)
    std::fs::write(&file, format!("{FIRST}\nexport function gamma(): number {{\n  return 3;\n}}\n")).unwrap();
    let edited = p.process_one(&file, FileEvent::Change, false, false);
    let FileOutcome::Updated { meta, replace: true, reindexed: true } = &edited else { panic!("{edited:?}") };
    {
        let rows = meta.rows.borrow();
        let rows = rows.as_ref().unwrap();
        assert!(!rows.kept_ids.is_empty(), "{rows:?}");
    }
    commit(&mut p, &file, edited);
    let after = stored(&p, &file);
    let before_ids: HashSet<&String> = before.iter().map(|r| &r.0).collect();
    assert!(after.iter().any(|r| before_ids.contains(&r.0)), "a stored row stays");
    assert!(p.worker.embedded.get() > embedded);

    // The file goes.
    std::fs::remove_file(&file).unwrap();
    let gone = p.process_one(&file, FileEvent::Unlink, false, false);
    assert!(matches!(gone, FileOutcome::PureDelete));
    commit(&mut p, &file, gone);
    assert!(stored(&p, &file).is_empty());
    assert!(p.meta().get(&file).is_none());
    p.close().unwrap();
}

#[test]
fn a_generated_file_has_no_rows_and_a_forced_file_is_rewritten() {
    let (root, _store, mut p) = setup("generated");
    let generated = format!("{root}/g.ts");
    std::fs::write(&generated, "// @generated by a tool\nexport {};\n").unwrap();
    match p.process_one(&generated, FileEvent::Change, false, false) {
        FileOutcome::Updated { meta, replace: true, reindexed: true } => {
            assert_eq!(meta.entry.has_vectors, Some(false));
            assert!(meta.rows.borrow().is_none());
        }
        other => panic!("{other:?}"),
    }
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();
    let first = p.process_one(&file, FileEvent::Change, false, false);
    commit(&mut p, &file, first);
    let before = stored(&p, &file);
    // force: no stored rows are read, so every row is written anew.
    let forced = p.process_one(&file, FileEvent::Change, true, false);
    commit(&mut p, &file, forced);
    let after = stored(&p, &file);
    assert_eq!(before.len(), after.len());
    assert!(after.iter().all(|r| !before.iter().any(|b| b.0 == r.0)));
}

#[test]
fn moved_rows_are_patched_in_place_with_an_id_index() {
    let (root, _store, mut p) = setup("patch");
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();
    let first = p.process_one(&file, FileEvent::Change, false, false);
    commit(&mut p, &file, first);
    p.block_on(p.table().ensure_scalar_index("id", "id_idx")).unwrap();
    let before = stored(&p, &file);
    std::fs::write(&file, format!("export const gamma = 3;\n\n{FIRST}")).unwrap();
    let edited = p.process_one(&file, FileEvent::Change, false, false);
    let FileOutcome::Updated { meta, .. } = &edited else { panic!("{edited:?}") };
    assert!(!meta.rows.borrow().as_ref().unwrap().patches.is_empty());
    commit(&mut p, &file, edited);
    let after = stored(&p, &file);
    let moved: Vec<_> = before.iter().filter_map(|b| after.iter().find(|a| a.0 == b.0).map(|a| (b.1, a.1))).collect();
    assert!(!moved.is_empty() && moved.iter().all(|(old, new)| new > old), "{moved:?}");
}

#[test]
fn the_lmdb_metacache_holds_what_the_processor_writes() {
    let (root, store, mut p) = setup_with("lmdb", |dir| Box::new(MetaCache::open(&dir.join("cache/meta.lmdb"), false).unwrap()));
    let lmdb = std::path::Path::new(&root).parent().unwrap().join("cache/meta.lmdb");
    let file = format!("{root}/a.ts");
    let doc = format!("{root}/notes.md");
    std::fs::write(&file, FIRST).unwrap();
    std::fs::write(&doc, "# Notes\n\nSome text about alpha.\n").unwrap();
    for f in [&file, &doc] {
        let outcome = p.process_one(f, FileEvent::Change, false, false);
        commit(&mut p, f, outcome);
    }
    let written = p.meta().get(&file).unwrap();
    p.close().unwrap();

    // LMDB allows 1 open of an environment per process, so each reader below
    // opens it after the last one closed.
    let reread = MetaCache::open(&lmdb, true).unwrap();
    let entry = MetaStore::get(&reread, &file).unwrap();
    assert_eq!(entry, written);
    assert_eq!((entry.has_vectors, entry.hash_version, entry.generation.as_deref()), (Some(true), Some(1), Some("g/chunker-7")));
    assert_eq!(MetaStore::get(&reread, &doc).unwrap().doc_status_refresh, Some(DocStatusRefresh::Indexed));
    assert_eq!(MetaStore::keys_with_prefix(&reread, &format!("{root}/")), vec![file.clone(), doc.clone()]);
    drop(reread);

    // A new processor on the same store and cache reads the entry back:
    // unchanged on disk is a skip, and a delete leaves no entry.
    let policy = Rc::new(ProjectFilePolicy::new(&root));
    let meta = Box::new(MetaCache::open(&lmdb, false).unwrap());
    let mut p = IndexProcessor::new(policy, &store, StubWorker::default(), meta, None, Some("g/chunker-7".into())).unwrap();
    assert!(matches!(p.process_one(&file, FileEvent::Change, false, false), FileOutcome::Unchanged));
    std::fs::remove_file(&file).unwrap();
    let gone = p.process_one(&file, FileEvent::Unlink, false, false);
    commit(&mut p, &file, gone);
    p.close().unwrap();
    let reread = MetaCache::open(&lmdb, true).unwrap();
    assert!(MetaStore::get(&reread, &file).is_none());
    assert!(MetaStore::get(&reread, &doc).is_some());
}

#[test]
fn a_failed_watcher_metadata_batch_leaves_all_entries_for_retry() {
    let (root, _, mut p) = setup_with("lmdb-batch", |dir| {
        Box::new(Arc::new(MetaCache::open(&dir.join("cache/meta.lmdb"), false).unwrap()))
    });
    let old = format!("{root}/old.ts");
    let new = format!("{root}/new.md");
    let invalid = format!("{root}/{}.ts", "a".repeat(4096));
    let entry = MetaEntry {
        hash: "hash".into(),
        mtime_ms: 1.0,
        size: 2,
        hash_version: Some(CURRENT_META_HASH_VERSION),
        has_vectors: Some(true),
        doc_status_refresh: None,
        generation: None,
    };
    p.write(&[], &[(old.clone(), pending(entry.clone(), None), false)], &[]).unwrap();
    let published = Rc::new(Cell::new(0));
    let calls = published.clone();
    p.set_on_commit(Box::new(move || calls.set(calls.get() + 1)));
    let updated = (new.clone(), pending(entry.clone(), None), true);
    let failed = p.write(&[], &[updated.clone(), (invalid, pending(entry, None), false)], std::slice::from_ref(&old));

    assert!(matches!(failed, Err(WriteError::Other(_))), "{failed:?}");
    assert!(p.meta().get(&new).is_none());
    assert!(p.meta().get(&old).is_some());
    assert_eq!(published.get(), 0);

    p.write(&[], &[updated], &[old.clone()]).unwrap();
    assert_eq!(p.meta().get(&new).unwrap().doc_status_refresh, Some(DocStatusRefresh::Indexed));
    assert!(p.meta().get(&old).is_none());
    assert_eq!(published.get(), 1);
}

#[test]
fn an_abort_between_chunks_fails_the_file_and_writes_nothing() {
    let (root, _store, mut p) = setup("abort");
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();
    let control = BatchControl::new(system_clock());
    // The watchdog passes after the first row: the second is never embedded.
    *p.worker.abort_after.borrow_mut() = Some((1, control.clone()));
    let outcome = p.process_one_controlled(&file, FileEvent::Change, false, false, &control);
    let FileOutcome::Failed(message) = &outcome else { panic!("{outcome:?}") };
    assert!(message.contains("AbortError"), "{message}");
    assert_eq!(p.worker.embedded.get(), 1);
    assert_eq!(control.aborted(), Some(AbortReason::WatchdogExpired));
    assert!(p.meta().get(&file).is_none());
    assert!(stored(&p, &file).is_empty());

    // processOne's catch tests the abort first: aborted, even a missing file
    // is a failure the queue defers; with no abort it is a delete, and any
    // other error a failure the queue logs and retries.
    let missing = format!("{root}/gone.ts");
    let fresh = BatchControl::new(system_clock());
    assert!(matches!(p.failed(&missing, "ENOENT", true, Some(&fresh)), FileOutcome::PureDelete));
    fresh.abort_with(AbortReason::Cancelled);
    assert!(matches!(p.failed(&missing, "ENOENT", true, Some(&fresh)), FileOutcome::Failed(_)));
    assert!(matches!(p.failed(&missing, "boom", false, Some(&BatchControl::new(system_clock()))), FileOutcome::Failed(_)));
    assert!(matches!(p.failed(&missing, "boom", false, None), FileOutcome::Retry));
}

#[test]
fn the_catch_up_refreshes_markdown_status_before_its_walk() {
    let (root, _store, mut p) = setup_with("doc-status", |dir| Box::new(MetaCache::open(&dir.join("cache/meta.lmdb"), false).unwrap()));
    let retired = format!("{root}/retired.md");
    let plain = format!("{root}/plain.md");
    std::fs::write(&retired, "---\nstatus: archived\n---\n# Retired\n\nOld text about alpha.\n").unwrap();
    std::fs::write(&plain, "# Plain\n\nCurrent text about beta.\n").unwrap();
    for f in [&retired, &plain] {
        let outcome = p.process_one(f, FileEvent::Change, false, false);
        commit(&mut p, f, outcome);
    }
    // Entries as a cache written before the doc_status column holds them.
    let lmdb = p.meta().lmdb().unwrap();
    for f in [&retired, &plain] {
        let mut entry = MetaStore::get(lmdb, f).unwrap();
        entry.doc_status_refresh = None;
        lmdb.delete(f).unwrap();
        lmdb.put(f, &crate::meta::port::from_port(&entry), false).unwrap();
    }
    assert_eq!(p.meta().get(&retired).unwrap().doc_status_refresh, None);

    p.known_paths();
    let mut state = WalkState::default();
    p.before_walk(&mut state, &|| false);
    assert!(state.errors.is_empty(), "{:?}", state.errors);
    assert!(p.meta().lmdb().unwrap().has_doc_status_refresh(&root).unwrap());
    assert_eq!(p.meta().get(&retired).unwrap().doc_status_refresh, Some(DocStatusRefresh::Pending));
    assert_eq!(p.meta().get(&plain).unwrap().doc_status_refresh, None);
    let mut found = WalkState::default();
    assert_eq!(p.visit(&retired, "retired.md", &mut found), Visit::Queue { force_reprocess: true, counted: true });
    assert_eq!(p.visit(&plain, "plain.md", &mut found), Visit::Present { cached: true });

    // The catch-up's forced reprocess rewrites the rows and clears the mark.
    let outcome = p.process_one(&retired, FileEvent::Change, true, false);
    assert!(matches!(outcome, FileOutcome::Updated { replace: true, .. }), "{outcome:?}");
    commit(&mut p, &retired, outcome);
    assert_eq!(p.meta().get(&retired).unwrap().doc_status_refresh, Some(DocStatusRefresh::Indexed));
    assert_eq!(p.visit(&retired, "retired.md", &mut found), Visit::Present { cached: true });
}

/// `catchupScan`'s visit queues only what the cache does not describe, as
/// Node's daemon does on an unchanged start (0 queued, every file skipped).
#[test]
fn the_catch_up_visit_queues_only_what_the_cache_does_not_describe() {
    let (root, _store, mut p) = setup("visit");
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();
    let outcome = p.process_one(&file, FileEvent::Change, false, false);
    commit(&mut p, &file, outcome);
    p.known_paths();
    let mut found = WalkState::default();

    // Unchanged: present, nothing queued.
    assert_eq!(p.visit(&file, "a.ts", &mut found), Visit::Present { cached: true });

    // Only the mtime moved: the hash check moves the entry's mtime, nothing queued.
    let before = p.meta().get(&file).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(later).unwrap();
    assert_eq!(p.visit(&file, "a.ts", &mut found), Visit::Present { cached: true });
    let after = p.meta().get(&file).unwrap();
    assert_ne!(after.mtime_ms.trunc(), before.mtime_ms.trunc());
    assert_eq!(MetaEntry { mtime_ms: before.mtime_ms, ..after.clone() }, before);
    assert_eq!(p.visit(&file, "a.ts", &mut found), Visit::Present { cached: true });

    // The same size with other content, then another size: queued, not forced.
    std::fs::write(&file, FIRST.replace("alpha", "gamma")).unwrap();
    assert_eq!(p.visit(&file, "a.ts", &mut found), Visit::Queue { force_reprocess: false, counted: true });
    std::fs::write(&file, format!("{FIRST}\n")).unwrap();
    assert_eq!(p.visit(&file, "a.ts", &mut found), Visit::Queue { force_reprocess: false, counted: true });

    // No entry: queued forced.
    let fresh = format!("{root}/b.ts");
    std::fs::write(&fresh, FIRST).unwrap();
    assert_eq!(p.visit(&fresh, "b.ts", &mut found), Visit::Queue { force_reprocess: true, counted: true });

    // Not indexable, or not there: absent, so a known entry for it is cleaned up.
    let image = format!("{root}/c.png");
    std::fs::write(&image, [0u8, 1, 2]).unwrap();
    assert_eq!(p.visit(&image, "c.png", &mut found), Visit::Absent);
    assert_eq!(p.visit(&format!("{root}/gone.ts"), "gone.ts", &mut found), Visit::Absent);
    assert!(found.errors.is_empty() && found.protected_paths.is_empty(), "{:?}", found.errors);
    assert!(p.catchup_scan());
}

#[test]
fn a_reindex_rewrites_the_registry_entry_as_on_reindex_does() {
    let (root, _store, mut p) = setup("reindexed");
    let file = format!("{root}/a.ts");
    std::fs::write(&file, FIRST).unwrap();
    let first = p.process_one(&file, FileEvent::Change, false, false);
    commit(&mut p, &file, first);
    let rows = stored(&p, &file).len();
    assert!(rows > 0);

    // No registry home (a run outside the daemon): nothing is written.
    let home = std::path::Path::new(&root).parent().unwrap().join("home");
    std::fs::create_dir_all(&home).unwrap();
    p.reindexed(1, 100);
    assert!(!home.join("projects.json").exists());

    // An unregistered root: nothing is written.
    p.set_registry_home(home.clone());
    p.reindexed(1, 100);
    assert!(!home.join("projects.json").exists());

    // The entry keeps its fields and key order; lastIndexed and chunkCount change.
    let old = "2026-01-01T00:00:00.000Z";
    let entry = serde_json::json!([{"root": root, "name": "repo", "vectorDim": 384, "modelTier": "small",
        "embedMode": "cpu", "lastIndexed": old, "chunkCount": 0, "status": "indexed", "later": "kept"}]);
    std::fs::write(home.join("projects.json"), serde_json::to_string_pretty(&entry).unwrap()).unwrap();
    p.reindexed(2, 1500);
    let after: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("projects.json")).unwrap()).unwrap();
    let e = after[0].as_object().unwrap();
    let keys: Vec<&str> = e.keys().map(String::as_str).collect();
    assert_eq!(keys, ["root", "name", "vectorDim", "modelTier", "embedMode", "lastIndexed", "chunkCount", "status", "later"]);
    assert_eq!(e["chunkCount"], serde_json::json!(rows));
    assert_ne!(e["lastIndexed"], serde_json::json!(old));
    assert_eq!((e["later"].as_str(), e["status"].as_str()), (Some("kept"), Some("indexed")));

    // An entry with no chunkCount gets it last, as the spread appends it.
    let entry = serde_json::json!([{"root": root, "name": "repo", "vectorDim": 384, "modelTier": "small",
        "embedMode": "cpu", "lastIndexed": old}]);
    std::fs::write(home.join("projects.json"), serde_json::to_string_pretty(&entry).unwrap()).unwrap();
    p.reindexed(1, 0);
    let after: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("projects.json")).unwrap()).unwrap();
    assert_eq!(after[0].as_object().unwrap().keys().last().map(String::as_str), Some("chunkCount"));
    p.close().unwrap();
}
