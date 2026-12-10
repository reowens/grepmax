use super::*;
use crate::daemon::projects::index_state::{footer, index_state, paused, with_migration};
use crate::generation::{COLBERT_MODEL, ONNX_PROFILE};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const SMALL_FP: &str = "3d8b95d90d95246f40018889cc2978a72a355633b333b09fcb812a5121810e17";

fn home(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-migration-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A small-tier entry 1 chunker version behind, so migrating in place.
fn behind(root: &str, extra: Value) -> Value {
    let mut v = json!({
        "root": root, "name": "p", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu",
        "lastIndexed": "2026-12-01T00:00:00.000Z", "chunkCount": 12, "status": "indexed", "chunkerVersion": 6,
        "embedModel": "onnx-community/granite-embedding-small-english-r2-ONNX",
        "mlxModel": "ibm-granite/granite-embedding-small-english-r2", "colbertModel": COLBERT_MODEL,
        "onnxProfile": *ONNX_PROFILE, "embeddingFingerprint": SMALL_FP,
    });
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}

struct Fake {
    count: Mutex<Option<GenerationCount>>,
    calls: AtomicUsize,
    idle: AtomicBool,
    failed: Mutex<HashSet<String>>,
    logs: Mutex<Vec<String>>,
    seen: Mutex<Option<(String, String)>>,
}

fn tracker(h: &Path, configured: Option<Generation>) -> (Arc<Migrations>, Arc<Fake>) {
    let fake = Arc::new(Fake {
        count: Mutex::new(Some(GenerationCount::default())),
        calls: AtomicUsize::new(0),
        idle: AtomicBool::new(true),
        failed: Mutex::new(HashSet::new()),
        logs: Mutex::new(Vec::new()),
        seen: Mutex::new(None),
    });
    let (c, i, f, l) = (fake.clone(), fake.clone(), fake.clone(), fake.clone());
    let m = Migrations::new(Deps {
        home: h.to_path_buf(),
        configured,
        embedder: embedder_generation(),
        count: Box::new(move |prefix, mark, failed| {
            c.calls.fetch_add(1, Ordering::SeqCst);
            *c.seen.lock().unwrap() = Some((prefix.to_string(), mark.to_string()));
            let mut n = (*c.count.lock().unwrap())?;
            // The failed set moves old files from left to failed, as countGeneration does.
            let moved = failed.len().min(n.left);
            n.left -= moved;
            n.failed += moved;
            Some(Ok(n))
        }),
        idle: Box::new(move |_| i.idle.load(Ordering::SeqCst)),
        failed: Box::new(move |_| f.failed.lock().unwrap().clone()),
        log: Box::new(move |m| l.logs.lock().unwrap().push(m)),
    });
    (m, fake)
}

fn write_registry(h: &Path, entries: Vec<Value>) {
    std::fs::write(h.join("projects.json"), serde_json::to_string_pretty(&entries).unwrap()).unwrap();
}

fn registry(h: &Path) -> Vec<Value> {
    serde_json::from_slice(&std::fs::read(h.join("projects.json")).unwrap()).unwrap()
}

fn set_count(f: &Fake, done: usize, left: usize) {
    *f.count.lock().unwrap() = Some(GenerationCount { done, left, failed: 0 });
}

#[test]
fn progress_is_counted_from_the_marks_and_the_finish_stamps_the_registry() {
    let h = home("finish");
    write_registry(&h, vec![behind("/r/a", json!({}))]);
    let (m, f) = tracker(&h, Some(embedder_generation()));
    set_count(&f, 3, 2);
    let p = m.refresh("/r/a").unwrap();
    assert_eq!(p, Some(Progress { files_done: 3, files_left: 2, files_failed: 0 }));
    let mark = format!("{SMALL_FP}/chunker-{CHUNKER_VERSION}");
    assert_eq!(*f.seen.lock().unwrap(), Some(("/r/a/".to_string(), mark)));
    assert_eq!(registry(&h)[0]["chunkerVersion"], json!(6), "files left: no stamp");
    assert_eq!(m.snapshot("/r/a"), p);

    // None left but the root still busy: counted, not stamped.
    set_count(&f, 5, 0);
    f.idle.store(false, Ordering::SeqCst);
    assert_eq!(m.refresh("/r/a").unwrap().unwrap().files_left, 0);
    assert_eq!(registry(&h)[0]["chunkerVersion"], json!(6));

    // Idle: the stamp keeps the entry's fields and takes the new identity.
    f.idle.store(true, Ordering::SeqCst);
    assert_eq!(m.refresh("/r/a").unwrap(), None);
    let e = &registry(&h)[0];
    assert_eq!(e["chunkerVersion"], json!(CHUNKER_VERSION));
    assert_eq!(e["embeddingFingerprint"], json!(embedder_generation().fingerprint));
    assert_eq!(e["lastIndexed"], json!("2026-12-01T00:00:00.000Z"));
    assert_eq!(e["chunkCount"], json!(12));
    assert_eq!(e["embedMode"], json!("cpu"));
    assert_eq!(
        *f.logs.lock().unwrap(),
        vec!["embedding migration finished for /r/a: 5 files on the new generation".to_string()]
    );
    // No longer migrating: nothing to report, nothing counted.
    let calls = f.calls.load(Ordering::SeqCst);
    assert_eq!(m.snapshot("/r/a"), None);
    assert_eq!(m.status(), Vec::<Value>::new());
    assert_eq!(f.calls.load(Ordering::SeqCst), calls);
}

#[test]
fn failed_files_are_counted_apart_and_do_not_hold_the_finish() {
    let h = home("failed");
    write_registry(&h, vec![behind("/r/a", json!({"embedMode": "gpu"}))]);
    let (m, f) = tracker(&h, Some(embedder_generation()));
    set_count(&f, 4, 1);
    f.failed.lock().unwrap().insert("/r/a/x.ts".into());
    assert_eq!(m.refresh("/r/a").unwrap(), None);
    assert_eq!(registry(&h)[0]["embedMode"], json!("gpu"));
    assert_eq!(
        *f.logs.lock().unwrap(),
        vec![
            "embedding migration finished for /r/a: 4 files on the new generation, 1 failed and keep their old rows until they index"
                .to_string()
        ]
    );
}

#[test]
fn a_registry_conflict_defers_the_finish() {
    let h = home("conflict");
    write_registry(&h, vec![behind("/r/a", json!({"rebuildId": "r1"}))]);
    let (m, f) = tracker(&h, Some(embedder_generation()));
    set_count(&f, 2, 0);
    assert_eq!(m.refresh("/r/a").unwrap(), Some(Progress { files_done: 2, files_left: 0, files_failed: 0 }));
    assert_eq!(registry(&h)[0]["chunkerVersion"], json!(6));
    assert_eq!(
        *f.logs.lock().unwrap(),
        vec!["migration finish deferred for /r/a: Project is reserved by an active rebuild".to_string()]
    );
}

#[test]
fn a_paused_daemon_has_no_metacache_so_the_progress_goes() {
    let h = home("paused");
    write_registry(&h, vec![behind("/r/a", json!({}))]);
    let (m, f) = tracker(&h, Some(embedder_generation()));
    set_count(&f, 1, 1);
    assert!(m.refresh("/r/a").unwrap().is_some());
    *f.count.lock().unwrap() = None;
    assert_eq!(m.refresh("/r/a").unwrap(), None);
    // Listed, with null counts, as Node lists a migrating project it has not counted.
    let listed = m.status();
    assert_eq!(listed, vec![json!({"root": "/r/a", "filesDone": null, "filesLeft": null, "filesFailed": null})]);
    m.close();
}

#[test]
fn a_migration_to_a_generation_gmaxd_does_not_embed_is_refused_before_anything_is_written() {
    let h = home("refused");
    let standard = resolve_generation(json!({"modelTier": "standard"}).as_object().unwrap()).unwrap();
    let i = &standard.identity;
    let entry = behind(
        "/r/s",
        json!({"modelTier": "standard", "vectorDim": 768, "embedModel": i.onnx_model, "mlxModel": i.mlx_model,
               "embeddingFingerprint": standard.fingerprint}),
    );
    write_registry(&h, vec![entry, behind("/r/a", json!({}))]);
    let before = std::fs::read(h.join("projects.json")).unwrap();
    let (m, f) = tracker(&h, Some(standard.clone()));
    set_count(&f, 0, 0);
    assert_eq!(m.refresh("/r/s").unwrap(), None);
    assert_eq!(m.snapshot("/r/s"), None);
    assert_eq!(m.status(), Vec::<Value>::new());
    // ping's answer without a tracker lists neither: /r/s is refused and
    // /r/a, which would migrate to the small tier, is stale under the
    // configured standard tier.
    assert_eq!(untracked_status(&h, Some(&standard)), Vec::<Value>::new());
    let small = embedder_generation();
    assert_eq!(untracked_status(&h, Some(&small)), vec![json!({"root": "/r/a", "filesDone": null, "filesLeft": null, "filesFailed": null})]);
    // The small project is stale under a standard config: not migrating, not refused.
    assert_eq!(m.refresh("/r/a").unwrap(), None);
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(h.join("projects.json")).unwrap(), before);
    let logs = f.logs.lock().unwrap().clone();
    assert_eq!(logs.len(), 1, "refused once per root: {logs:?}");
    assert!(logs[0].starts_with("embedding migration refused for /r/s: "), "{}", logs[0]);
    assert!(logs[0].contains("configures the standard tier") && logs[0].contains("gmaxd embeds only the small tier"));
}

#[test]
fn snapshot_schedules_1_recount_per_interval_and_close_stops_the_timers() {
    let h = home("schedule");
    write_registry(&h, vec![behind("/r/a", json!({}))]);
    let (m, f) = tracker(&h, Some(embedder_generation()));
    set_count(&f, 1, 3);
    // The first snapshot has nothing yet and schedules a count at once.
    assert_eq!(m.snapshot("/r/a"), None);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while f.calls.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
    // A fresh count is answered without a recount.
    assert_eq!(m.snapshot("/r/a").unwrap().files_left, 3);
    m.schedule("/r/a");
    m.schedule("/r/a");
    m.close();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(f.calls.load(Ordering::SeqCst), 1);
    assert!(m.lock().timers.is_empty());
}

#[test]
fn the_index_state_carries_the_migration_after_pending_files_and_the_footer_says_so() {
    let p = Progress { files_done: 7, files_left: 5, files_failed: 1 };
    let mut s = index_state(None, false, Some("indexed"));
    with_migration(&mut s, Some(p));
    assert_eq!(
        serde_json::to_string(&s).unwrap(),
        r#"{"indexing":true,"pendingFiles":5,"migration":{"filesDone":7,"filesLeft":5,"filesFailed":1},"verifying":false,"failedFiles":0,"degraded":false,"watcherMode":"native","catchupRunning":false,"overflowCount":0}"#
    );
    assert_eq!(
        footer(&s).as_deref(),
        Some("[index: migrating embeddings · 7 files done · 5 left · 1 failed · results may be incomplete — retry for full coverage]")
    );
    // The migration's own line stands for the catch-up while files are left.
    let running = crate::daemon::projects::health::HealthState { catchup_running: true, ..Default::default() };
    let mut s = index_state(Some(running.clone()), true, Some("indexed"));
    with_migration(&mut s, Some(Progress { files_failed: 0, ..p }));
    assert_eq!(
        footer(&s).as_deref(),
        Some("[index: migrating embeddings · 7 files done · 5 left · results may be incomplete — retry for full coverage]")
    );
    // None left: the field stays, the root is not indexing for it.
    let mut s = index_state(Some(running), true, Some("indexed"));
    with_migration(&mut s, Some(Progress { files_done: 9, files_left: 0, files_failed: 0 }));
    assert_eq!(s["indexing"], json!(false));
    assert_eq!(s["migration"]["filesLeft"], json!(0));
    assert!(footer(&s).unwrap().contains("reconciling filesystem changes"));
    // Paused: nothing indexing or pending, the migration still shown.
    let mut s = index_state(None, false, Some("indexed"));
    with_migration(&mut s, Some(p));
    paused(&mut s);
    assert_eq!((s["indexing"].clone(), s["pendingFiles"].clone()), (json!(false), json!(0)));
    assert_eq!(s["migration"]["filesDone"], json!(7));
    // No migration: unchanged.
    let mut s = index_state(None, false, Some("indexed"));
    let before = s.clone();
    with_migration(&mut s, None);
    assert_eq!(s, before);
}

/// Node's agent footer for 12 index states around a migration
/// (`check/migration/footer-cases.ts`, from `formatIndexStateFooter`).
#[test]
fn the_footer_equals_nodes_around_a_migration() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../check/migration/footer-node.json")).unwrap();
    assert_eq!(cases.len(), 12);
    for c in cases {
        assert_eq!(footer(&c["state"]), c["footer"].as_str().map(str::to_string), "{}", c["name"]);
    }
}
