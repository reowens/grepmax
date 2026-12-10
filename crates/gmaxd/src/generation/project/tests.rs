use super::*;
use crate::generation::{COLBERT_MODEL, ONNX_PROFILE, resolve_generation};

const SMALL_FP: &str = "3d8b95d90d95246f40018889cc2978a72a355633b333b09fcb812a5121810e17";

fn home(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-project-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A registry entry built on the small tier, with `extra` merged over it.
fn entry(root: &str, extra: Value) -> Value {
    let mut v = json!({
        "root": root, "name": "p", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu",
        "lastIndexed": "2026-12-09T00:00:00.000Z", "status": "indexed", "chunkerVersion": 7,
        "embedModel": "onnx-community/granite-embedding-small-english-r2-ONNX",
        "mlxModel": "ibm-granite/granite-embedding-small-english-r2", "colbertModel": COLBERT_MODEL,
        "onnxProfile": *ONNX_PROFILE, "embeddingFingerprint": SMALL_FP,
    });
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}

/// An entry built on the standard tier: another vector size, so stale.
fn stale(root: &str, status: &str) -> Value {
    let standard = resolve_generation(json!({"modelTier": "standard"}).as_object().unwrap()).unwrap();
    let i = &standard.identity;
    entry(
        root,
        json!({
            "modelTier": "standard", "vectorDim": 768, "embedModel": i.onnx_model, "mlxModel": i.mlx_model,
            "embeddingFingerprint": standard.fingerprint, "status": status,
        }),
    )
}

fn with_registry(name: &str, entries: Vec<Value>) -> ProjectGeneration {
    let h = home(name);
    std::fs::write(h.join("projects.json"), serde_json::to_string(&entries).unwrap()).unwrap();
    ProjectGeneration::embedder(h)
}

#[test]
fn the_sync_refuses_a_stale_project_whatever_its_status() {
    let g = with_registry("stale", vec![stale("/r/a", "indexed"), stale("/r/b", "pending")]);
    for root in ["/r/a", "/r/b"] {
        assert_eq!(g.sync_target(root).unwrap_err().to_string(), STALE_REFUSAL);
    }
    // The watch refusal is for an indexed project only.
    assert_eq!(g.refuse_stale_watch("/r/a").unwrap_err().to_string(), STALE_REFUSAL);
    g.refuse_stale_watch("/r/b").unwrap();
    g.refuse_stale_watch("/r/unregistered").unwrap();
    // A stale project is not migrating: no target.
    assert_eq!(g.target("/r/a").unwrap(), None);
}

#[test]
fn the_migration_target_is_the_mark_while_an_indexed_project_migrates() {
    let g = with_registry(
        "target",
        vec![
            entry("/r/current", json!({})),
            entry("/r/behind", json!({"chunkerVersion": 6})),
            entry("/r/behind-pending", json!({"chunkerVersion": 6, "status": "pending"})),
        ],
    );
    let mark = format!("{SMALL_FP}/chunker-7");
    assert_eq!(g.mark(), mark);
    assert_eq!(g.sync_target("/r/current").unwrap(), None);
    assert_eq!(g.sync_target("/r/behind").unwrap(), Some(mark.clone()));
    assert_eq!(g.target("/r/behind").unwrap(), Some(mark.clone()));
    assert_eq!(g.sync_target("/r/behind-pending").unwrap(), None);
    assert_eq!(g.sync_target("/r/unregistered").unwrap(), None);
    // `embeddingMigrationStatus` lists only the migrating project.
    assert_eq!(
        g.migrating_projects(),
        vec![json!({"root": "/r/behind", "filesDone": null, "filesLeft": null, "filesFailed": null})]
    );
}

#[test]
fn a_registry_that_cannot_be_read() {
    let h = home("bad-registry");
    std::fs::write(h.join("projects.json"), "{").unwrap();
    let g = ProjectGeneration::embedder(h);
    assert!(g.sync_target("/r/a").unwrap_err().to_string().starts_with("Invalid project registry JSON"));
    assert!(g.target("/r/a").is_err());
    assert_eq!(g.migrating_projects(), Vec::<Value>::new());
    // No registry file is an empty registry.
    let g = ProjectGeneration::embedder(home("no-registry"));
    assert_eq!(g.sync_target("/r/a").unwrap(), None);
}

#[test]
fn the_registry_is_read_only_for_the_embedders_own_mark() {
    let mark = ProjectGeneration::embedder(PathBuf::new()).mark();
    assert!(ProjectGeneration::for_mark(Some(&mark)).is_some());
    assert!(ProjectGeneration::for_mark(Some("other/chunker-7")).is_none());
    assert!(ProjectGeneration::for_mark(None).is_none());
}

#[test]
fn a_rebuild_is_pending_while_a_journal_exists() {
    let h = home("journal");
    assert!(!rebuild_pending(&h));
    assert!(!rebuild_pending(&h.join("missing")));
    // An invalid temp is not a rebuild (Node deletes it).
    std::fs::write(h.join("rebuild-journal.json.r1.tmp"), "{}").unwrap();
    assert!(!rebuild_pending(&h));
    let journal = json!({
        "rebuildId": "r2", "phase": "reserved", "targetFingerprint": SMALL_FP,
        "previous": [entry("/r/a", json!({}))], "reserved": [],
    });
    std::fs::write(h.join("rebuild-journal.json.r2.tmp"), journal.to_string()).unwrap();
    assert!(rebuild_pending(&h));
    std::fs::remove_file(h.join("rebuild-journal.json.r2.tmp")).unwrap();
    // A journal file counts even when it does not parse: Node's read throws.
    std::fs::write(h.join("rebuild-journal.json"), "not json").unwrap();
    assert!(rebuild_pending(&h));
}

#[test]
fn the_cached_target_follows_the_registry() {
    let g = with_registry("cached", vec![entry("/r/a", json!({}))]);
    let path = g.home.join("projects.json");
    let mut t = CachedTarget::new(g.clone(), "/r/a");
    assert_eq!(t.get().unwrap(), None);
    // saveRegistry writes a temp file and renames it over the registry.
    let behind = serde_json::to_string(&vec![entry("/r/a", json!({"chunkerVersion": 6}))]).unwrap();
    std::fs::write(g.home.join("projects.json.tmp"), behind).unwrap();
    std::fs::rename(g.home.join("projects.json.tmp"), &path).unwrap();
    assert_eq!(t.get().unwrap(), Some(g.mark()));
    std::fs::remove_file(&path).unwrap();
    assert_eq!(t.get().unwrap(), None);
    std::fs::write(&path, "{").unwrap();
    assert!(t.get().is_err());
}
