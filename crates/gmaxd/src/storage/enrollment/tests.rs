use super::*;
use arrow_array::{ArrayRef, RecordBatch, RecordBatchIterator, StringArray};
use std::os::unix::fs::symlink;
use std::sync::Arc;

#[path = "tests/coordinator.rs"]
mod coordinator;

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("gmax-preflight-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        let base = base.canonicalize().unwrap();
        let root = base.join("projects/synthetic");
        let home = base.join("primary");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(&home).unwrap();
        Self { base, root, home }
    }

    async fn check(&self) -> Value {
        let report = inspect(&self.root, &self.home, None).await;
        assert_eq!(report["canEnroll"], false);
        let text = report.to_string();
        assert!(!text.contains(self.base.to_str().unwrap()) && !text.contains("synthetic"));
        report
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn register(home: &Path, root: &Path) {
    let entry = json!([{
        "root": root, "status": "registered", "name": "synthetic", "modelTier": "small",
        "vectorDim": 384, "embedMode": "cpu", "lastIndexed": "t"
    }]);
    fs::write(home.join("projects.json"), entry.to_string()).unwrap();
}

#[tokio::test]
async fn quiet_home_does_not_prove_exclusion_or_create_state() {
    let f = Fixture::new();
    let out = f.check().await;
    assert_eq!(out["state"], "unverified");
    assert_eq!(out["checks"]["writerExclusion"], "unverified");
    for key in ["registrationOverlap", "indexedRows", "writerMarkers"] {
        assert_eq!(out["checks"][key], "noneObserved");
    }
    assert_eq!(fs::read_dir(&f.home).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&f.root).unwrap().count(), 0);
}

#[tokio::test]
async fn registration_only_in_either_direction_and_aliases_block() {
    let f = Fixture::new();
    let alias = f.base.join("alias");
    symlink(&f.root, &alias).unwrap();
    for root in [&f.root, f.root.parent().unwrap(), &f.root.join("nested"), &alias.join("missing")] {
        register(&f.home, root);
        let out = f.check().await;
        assert_eq!(out["state"], "blocked");
        assert_eq!(out["checks"]["registrationOverlap"], "present");
    }
    register(&f.home, &f.base.join("projects/synthetic-sibling"));
    assert_eq!(f.check().await["checks"]["registrationOverlap"], "noneObserved");
    register(&f.home, &f.root);
    assert_eq!(inspect(&alias, &f.home, None).await["checks"]["registrationOverlap"], "present");
}

#[tokio::test]
async fn routed_and_override_homes_do_not_hide_each_other() {
    let f = Fixture::new();
    let secondary = f.base.join("secondary");
    let selected = f.base.join("selected");
    fs::create_dir(&secondary).unwrap();
    fs::create_dir(&selected).unwrap();
    register(&secondary, &f.root);
    fs::write(f.home.join("stores.json"), json!({"stores":[
        {"prefix": f.base.join("elsewhere"), "home": secondary},
        {"prefix": f.base.join("other"), "home": f.base.join("offline")}
    ]}).to_string()).unwrap();
    fs::write(selected.join("daemon.pid"), "untrusted").unwrap();
    let out = inspect(&f.root, &f.home, Some(&selected)).await;
    assert_eq!(out["checks"]["ordinaryStores"], "unknown");
    assert_eq!(out["checks"]["registrationOverlap"], "present");
    assert_eq!(out["checks"]["writerMarkers"], "present");
    assert_eq!(out["canEnroll"], false);
    assert!(!f.base.join("offline").exists());
}

#[tokio::test]
async fn unknown_writer_and_exclusive_intent_are_preserved() {
    let f = Fixture::new();
    let lock = f.home.join("LOCK");
    fs::write(&lock, "legacy writer").unwrap();
    assert_eq!(f.check().await["checks"]["writerMarkers"], "present");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "legacy writer");
    fs::remove_file(lock).unwrap();
    let lease = f.home.join("lancedb.lease");
    let readers = lease.join("readers");
    fs::create_dir_all(&readers).unwrap();
    let owner = readers.join("old.json");
    fs::write(&owner, r#"{"pid":123,"role":"legacy"}"#).unwrap();
    let out = f.check().await;
    assert_eq!(out["checks"]["writerMarkers"], "present");
    assert_eq!(out["checks"]["indexedRows"], "unknown");
    assert_eq!(fs::read_to_string(&owner).unwrap(), r#"{"pid":123,"role":"legacy"}"#);
    fs::remove_file(owner).unwrap();
    assert_eq!(f.check().await["checks"]["writerMarkers"], "noneObserved");
    fs::create_dir(lease.join("exclusive-intent")).unwrap();
    assert_eq!(f.check().await["checks"]["writerMarkers"], "present");
    assert!(lease.join("exclusive-intent").is_dir());
}

#[tokio::test]
async fn nested_legacy_store_blocks_without_opening_it() {
    let f = Fixture::new();
    let dir = f.root.join(".gmax/lancedb");
    fs::create_dir_all(&dir).unwrap();
    let out = f.check().await;
    assert_eq!(out["state"], "blocked");
    assert_eq!(out["checks"]["ordinaryStores"], "overlap");
    assert_eq!(out["checks"]["indexedRows"], "unknown");
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
}

#[tokio::test]
async fn existing_rows_in_a_removed_project_block_without_table_changes() {
    let f = Fixture::new();
    let alias = f.base.join("old-name");
    symlink(&f.root, &alias).unwrap();
    let path = alias.join("missing/report.txt");
    let paths: ArrayRef = Arc::new(StringArray::from(vec![path.to_str().unwrap()]));
    let batch = RecordBatch::try_from_iter([("path", paths)]).unwrap();
    let batches = RecordBatchIterator::new(vec![Ok(batch.clone())], batch.schema());
    let dir = f.home.join("lancedb");
    fs::create_dir(&dir).unwrap();
    let table = dir.join("chunks.lance");
    let ds = lance::Dataset::write(batches, table.to_str().unwrap(), None).await.unwrap();
    let out = f.check().await;
    assert_eq!(out["checks"]["registrationOverlap"], "noneObserved");
    assert_eq!(out["checks"]["indexedRows"], "present");
    assert_eq!(out["state"], "blocked");
    assert_eq!(ds.latest_version_id().await.unwrap(), ds.version_id());
    assert!(!f.home.join("lancedb.lease").exists());
}

#[tokio::test]
async fn damaged_metadata_and_missing_sources_never_report_a_clean_check() {
    let f = Fixture::new();
    fs::write(f.home.join("projects.json"), "[{}]").unwrap();
    symlink(f.base.join("absent"), f.home.join("lancedb")).unwrap();
    let out = f.check().await;
    assert_eq!(out["checks"]["registrationOverlap"], "unknown");
    assert_eq!(out["checks"]["indexedRows"], "unknown");
    fs::write(f.home.join("stores.json"), "bad").unwrap();
    assert_eq!(f.check().await["checks"]["ordinaryStores"], "unknown");
    fs::remove_dir(&f.root).unwrap();
    assert_eq!(f.check().await["checks"]["source"], "unavailable");
    assert!(!f.root.exists());
}

#[tokio::test]
async fn controller_scans_retained_rows_under_an_original_spelling() {
    use lance::dataset::{WriteMode, WriteParams};
    let f = Fixture::new();
    let original = f.base.join("previous-location");
    let lance = f.home.join("lancedb");
    fs::create_dir(&lance).unwrap();
    let table = lance.join("chunks.lance");
    for (path, params) in [
        (original.join("historical.txt"), None),
        (f.base.join("ordinary-sibling/sibling.txt"),
         Some(WriteParams { mode: WriteMode::Overwrite, ..Default::default() })),
    ] {
        let paths: ArrayRef = Arc::new(StringArray::from(vec![path.to_str().unwrap()]));
        let batch = RecordBatch::try_from_iter([("path", paths)]).unwrap();
        let reader = RecordBatchIterator::new(vec![Ok(batch.clone())], batch.schema());
        lance::Dataset::write(reader, table.to_str().unwrap(), params).await.unwrap();
    }
    let request = ControllerRequest { source: f.root.clone(), spellings: vec![original],
                                      homes: vec![f.home.clone()] };
    let report = inspect_controller(request).await.unwrap();
    assert_eq!(report["checks"]["indexedRows"], "present");
    assert_eq!(report["checks"]["writerExclusion"], "unverified");
    assert_eq!(report["canEnroll"], false);
}

#[tokio::test]
async fn controller_requires_coverage_of_all_manifest_files() {
    use lance::dataset::{WriteMode, WriteParams};

    for enable_v2_manifest_paths in [false, true] {
        let f = Fixture::new();
        let original = f.base.join("ordinary-sibling");
        let path = original.join("report.txt");
        let paths: ArrayRef = Arc::new(StringArray::from(vec![path.to_str().unwrap()]));
        let batch = RecordBatch::try_from_iter([("path", paths)]).unwrap();
        let reader = RecordBatchIterator::new(vec![Ok(batch.clone())], batch.schema());
        let table = f.home.join("lancedb/chunks.lance");
        fs::create_dir(table.parent().unwrap()).unwrap();
        let params = WriteParams { enable_v2_manifest_paths, ..Default::default() };
        let dataset = lance::Dataset::write(reader, table.to_str().unwrap(), Some(params)).await.unwrap();
        let request = || ControllerRequest { source: f.root.clone(), spellings: Vec::new(),
                                            homes: vec![f.home.clone()] };
        let versions = table.join("_versions");
        fs::write(versions.join("latest_version_hint.json"), br#"{"version":1}"#).unwrap();
        let report = inspect_controller(request()).await.unwrap();
        assert_eq!(report["checks"]["indexedRows"], "noneObserved");

        let extra = versions.join("unaccounted.manifest");
        fs::write(&extra, b"unverified").unwrap();
        let report = inspect_controller(request()).await.unwrap();
        assert_eq!(report["checks"]["indexedRows"], "unknown");
        assert!(extra.exists());
        fs::remove_file(extra).unwrap();

        let extra = versions.join(if enable_v2_manifest_paths { "1.manifest" }
                                  else { "18446744073709551614.manifest" });
        fs::write(&extra, b"duplicate version").unwrap();
        let report = inspect_controller(request()).await.unwrap();
        assert_eq!(report["checks"]["indexedRows"], "unknown");
        assert!(extra.exists());
        assert_eq!(dataset.version_id(), 1);
        fs::remove_file(extra).unwrap();

        let path = f.base.join("new-sibling/report.txt");
        let paths: ArrayRef = Arc::new(StringArray::from(vec![path.to_str().unwrap()]));
        let batch = RecordBatch::try_from_iter([("path", paths)]).unwrap();
        let reader = RecordBatchIterator::new(vec![Ok(batch.clone())], batch.schema());
        let params = WriteParams { mode: WriteMode::Overwrite, enable_v2_manifest_paths, ..Default::default() };
        lance::Dataset::write(reader, table.to_str().unwrap(), Some(params)).await.unwrap();
        let report = inspect_controller(ControllerRequest { spellings: vec![original], ..request() }).await.unwrap();
        assert_eq!(report["checks"]["indexedRows"], "present");
    }
}
