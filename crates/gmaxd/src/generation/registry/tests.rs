use super::*;
use crate::generation::{embedder_generation, resolve_generation};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gmaxd-registry-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn raw(v: Value) -> RawEntry {
    v.as_object().unwrap().clone()
}

fn base(root: &str) -> RawEntry {
    raw(json!({"root": root, "name": "p", "vectorDim": 384, "modelTier": "small", "embedMode": "cpu", "lastIndexed": "t"}))
}

fn stamp(root: &str) -> FullSyncStamp {
    FullSyncStamp {
        root: root.into(),
        name: None,
        generation: embedder_generation(),
        embed_mode: "cpu".into(),
        chunk_count: 32.0,
        chunker_version: 7.0,
        indexed_at: Some("2026-12-09T00:00:00.000Z".into()),
        expected_fingerprint: None,
        expected_rebuild_id: None,
    }
}

#[cfg(unix)]
#[test]
fn registry_permissions_allow_only_owner_writes() {
    use std::os::unix::fs::PermissionsExt;

    let home = scratch("permissions");
    let registry = registry_path(&home);
    assert!(!crate::generation::project::rebuild_pending(&home));
    assert_eq!(std::fs::metadata(&registry).unwrap().permissions().mode() & 0o077, 0);

    let stale = home.join("stale");
    let tmp = home.join("projects.json.tmp");
    std::fs::write(&stale, "previous temporary contents").unwrap();
    std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o666)).unwrap();
    std::fs::hard_link(&stale, &tmp).unwrap();
    std::fs::set_permissions(&registry, std::fs::Permissions::from_mode(0o664)).unwrap();

    register_project(&home, &base("/registry-permissions-fixture")).unwrap();
    assert_eq!(std::fs::metadata(&registry).unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(load_raw(&home).unwrap().len(), 1);
    assert_eq!(std::fs::read_to_string(&stale).unwrap(), "previous temporary contents");
    assert!(!tmp.exists());
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn register_replaces_by_root_and_keeps_unmodelled_fields() {
    let home = scratch("register");
    let a = home.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let a = a.to_string_lossy().into_owned();
    let mut first = base(&a);
    first.insert("chunkCount".into(), json!(5));
    first.insert("futureField".into(), json!({"x": [1, 2]}));
    register_project(&home, &first).unwrap();
    register_project(&home, &base("/nowhere/b")).unwrap();
    let text = std::fs::read_to_string(registry_path(&home)).unwrap();
    assert!(text.starts_with("[\n  {\n    \"root\": "), "{text}");
    assert!(text.ends_with("]\n"));
    let entries = load_raw(&home).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].get("futureField"), Some(&json!({"x": [1, 2]})));
    let keys: Vec<&str> = entries[0].keys().map(String::as_str).collect();
    assert_eq!(keys, ["root", "name", "vectorDim", "modelTier", "embedMode", "lastIndexed", "chunkCount", "futureField"]);
    let mut again = base(&a);
    again.insert("name".into(), json!("renamed"));
    register_project(&home, &again).unwrap();
    let entries = load_raw(&home).unwrap();
    assert_eq!(entries[0].get("name"), Some(&json!("renamed")));
    assert_eq!(entries[0].get("futureField"), None, "registerProject replaces the whole entry");
    assert!(register_project(&home, &raw(json!({"root": ""}))).unwrap_err().to_string().contains("Invalid project registry entry"));
    remove_project(&home, "/nowhere/b").unwrap();
    assert_eq!(load_registry(&home).unwrap().len(), 1);
    assert!(!home.join("projects.json.lock").exists());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn register_refuses_worktrees_and_aliases_and_clears_declined() {
    let home = scratch("refuse");
    let wt = home.join("wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), "gitdir: /repo/.git/worktrees/wt\n").unwrap();
    let err = register_project(&home, &base(&wt.to_string_lossy())).unwrap_err().to_string();
    assert!(err.starts_with(WORKTREE_REFUSAL), "{err}");

    let real = home.join("real");
    std::fs::create_dir_all(real.join("inner")).unwrap();
    let link = home.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let real_s = real.to_string_lossy().into_owned();
    std::fs::write(home.join("declined.json"), json!({"roots": [format!("{real_s}/inner"), "/elsewhere", "rel"]}).to_string()).unwrap();
    register_project(&home, &base(&real_s)).unwrap();
    let declined: Value = serde_json::from_str(&std::fs::read_to_string(home.join("declined.json")).unwrap()).unwrap();
    assert_eq!(declined, json!({"roots": ["/elsewhere"]}));
    let err = register_project(&home, &base(&link.to_string_lossy())).unwrap_err().to_string();
    assert_eq!(err, format!("Project root resolves to already registered project {real_s}"));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn stamp_keeps_previous_order_and_drops_rebuild_id() {
    let home = scratch("stamp");
    let mut prev = base("/r/p");
    prev.insert("status".into(), json!("pending"));
    prev.insert("extra".into(), json!(true));
    register_project(&home, &prev).unwrap();
    let entry = stamp_project_full_sync(&home, &stamp("/r/p")).unwrap();
    let keys: Vec<&str> = entry.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "root", "name", "vectorDim", "modelTier", "embedMode", "lastIndexed", "status", "extra", "embedModel", "mlxModel",
            "colbertModel", "onnxProfile", "embeddingFingerprint", "chunkCount", "chunkerVersion"
        ]
    );
    assert_eq!(entry.get("status"), Some(&json!("indexed")));
    assert_eq!(entry.get("chunkCount"), Some(&json!(32)));
    assert_eq!(load_raw(&home).unwrap()[0], entry);

    let mut reserved = entry.clone();
    reserved.insert("rebuildId".into(), json!("r1"));
    register_project(&home, &reserved).unwrap();
    let err = stamp_project_full_sync(&home, &stamp("/r/p")).unwrap_err();
    assert_eq!(err.to_string(), "Project is reserved by an active rebuild");
    assert!(err.downcast_ref::<RegistryConflict>().is_some());
    let mut s = stamp("/r/p");
    s.expected_rebuild_id = Some(Some("r2".into()));
    assert_eq!(stamp_project_full_sync(&home, &s).unwrap_err().to_string(), "Project rebuild identity changed during indexing");
    s.expected_rebuild_id = Some(Some("r1".into()));
    s.expected_fingerprint = Some(None);
    assert_eq!(stamp_project_full_sync(&home, &s).unwrap_err().to_string(), "Project embedding fingerprint changed during indexing");
    s.expected_fingerprint = Some(Some(embedder_generation().fingerprint));
    let done = stamp_project_full_sync(&home, &s).unwrap();
    assert!(!done.contains_key("rebuildId"));

    let fresh = stamp_project_full_sync(&home, &stamp("/r/new")).unwrap();
    assert_eq!(fresh.get("name"), Some(&json!("new")));
    assert_eq!(load_registry(&home).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_held_lock_is_an_error_and_numbers_print_as_javascript() {
    let home = scratch("lock");
    std::fs::write(registry_path(&home), "[{\"root\":\"/r\",\"name\":\"n\",\"vectorDim\":3.84e2,\"modelTier\":\"small\",\"embedMode\":\"cpu\",\"lastIndexed\":\"t\"}]").unwrap();
    std::fs::create_dir(home.join("projects.json.lock")).unwrap();
    let start = std::time::Instant::now();
    let err = remove_project(&home, "/x").unwrap_err().to_string();
    assert_eq!(err, "Lock file is already being held");
    assert!(start.elapsed() >= REGISTRY_LOCK_WAIT, "{:?}", start.elapsed());
    std::fs::remove_dir(home.join("projects.json.lock")).unwrap();
    remove_project(&home, "/x").unwrap();
    let text = std::fs::read_to_string(registry_path(&home)).unwrap();
    assert!(text.contains("\"vectorDim\": 384,"), "{text}");
    let g = resolve_generation(&raw(json!({"modelTier": "small"}))).unwrap();
    assert_eq!(g, embedder_generation());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_lock_another_process_releases_soon_is_waited_for() {
    let home = scratch("wait");
    std::fs::write(registry_path(&home), "[]\n").unwrap();
    let lock = lock_path_of(&home);
    std::fs::create_dir(&lock).unwrap();
    let holder = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::remove_dir(lock).unwrap();
    });
    register_project(&home, &base("/wait/a")).unwrap();
    holder.join().unwrap();
    assert_eq!(load_raw(&home).unwrap().len(), 1);
    assert!(!lock_path_of(&home).exists());
    let _ = std::fs::remove_dir_all(&home);
}

fn lock_path_of(home: &Path) -> PathBuf {
    crate::lease::lock::lock_path(&std::fs::canonicalize(registry_path(home)).unwrap())
}

#[test]
fn the_daemons_threads_take_turns_at_the_registry_lock() {
    let home = scratch("turns");
    let threads: Vec<_> = (0..8)
        .map(|i| {
            let home = home.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    register_project(&home, &base(&format!("/turns/{i}"))).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert_eq!(load_raw(&home).unwrap().len(), 8);
    let _ = std::fs::remove_dir_all(&home);
}
