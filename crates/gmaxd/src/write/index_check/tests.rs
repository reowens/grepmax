use super::*;
use crate::chunk::chunker::PreparedRow;
use crate::embed::VECTOR_DIM;
use crate::write::rows::{Embedding, Record};
use crate::write::table::COLBERT_DIM;

fn record(path: &str, n: i64) -> Record {
    Record {
        id: uuid::Uuid::new_v4().to_string(),
        path: path.into(),
        hash: "h".into(),
        row: PreparedRow {
            content: format!("f{n}"),
            start_line: n,
            end_line: n + 1,
            chunk_index: n,
            is_anchor: false,
            chunk_type: String::new(),
            complexity: None,
            is_exported: false,
            defined_symbols: vec![],
            referenced_symbols: vec![],
            type_referenced_symbols: vec![],
            member_referenced_symbols: vec![],
            role: String::new(),
            parent_symbol: String::new(),
            imports: vec![],
            exports: vec![],
            file_skeleton: String::new(),
            doc_status: None,
        },
        embedding: Embedding {
            vector: vec![0.5; VECTOR_DIM],
            colbert: vec![1],
            colbert_scale: 1.0,
            pooled_colbert_48d: Some(vec![0.25; COLBERT_DIM as usize]),
            doc_token_ids: Some(vec![101, 102]),
        },
    }
}

fn temp_store(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("gmaxd-index-check-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("lancedb").to_string_lossy().into_owned()
}

fn owner() -> bool {
    true
}

fn paused() -> bool {
    false
}

/// The interval since the last check has passed.
fn age(dir: &str) {
    if let Some(s) = stores().get_mut(&key(dir)) {
        s.last_check = s.last_check.map(|t| t - MAINTENANCE_INTERVAL - Duration::from_secs(1));
    }
}

fn last_check(dir: &str) -> Option<Instant> {
    stores().get(&key(dir)).and_then(|s| s.last_check)
}

/// Waits for a running check, as `close()` does, without closing.
fn settled(dir: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut all = stores();
    while all.get(&key(dir)).is_some_and(|s| s.running) && Instant::now() < deadline {
        all = SETTLED.wait_timeout(all, Duration::from_millis(100)).unwrap().0;
    }
}

async fn indices(db: &WriteTable) -> Vec<(String, Vec<String>, usize, usize)> {
    let table = db.open_existing().await.unwrap().unwrap();
    let mut out = Vec::new();
    for i in table.list_indices().await.unwrap() {
        let s = table.index_stats(&i.name).await.unwrap().unwrap();
        out.push((i.name.clone(), i.columns.clone(), s.num_indexed_rows, s.num_unindexed_rows));
    }
    out.sort();
    out
}

fn path_and_id(rows: usize, unindexed: usize) -> Vec<(String, Vec<String>, usize, usize)> {
    vec![("id_idx".into(), vec!["id".into()], rows, unindexed), ("path_idx".into(), vec!["path".into()], rows, unindexed)]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_the_daemon_does_not_own_gets_no_index() {
    let dir = temp_store("unowned");
    let db = WriteTable::connect(&dir).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0), record("/r/b.ts", 1)]).await.unwrap();
    assert!(!running(&dir));
    assert!(indices(&db).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_store_is_checked_at_start_then_after_a_write_once_the_interval_passes() {
    let dir = temp_store("owned");
    own(&dir, owner);
    start(&dir).await;
    assert!(!running(&dir), "no table: nothing to check");
    assert!(last_check(&dir).is_some(), "the check's time is kept, as Node's skipped check keeps it");

    let db = WriteTable::connect(&dir).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0), record("/r/a.ts", 1)]).await.unwrap();
    settled(&dir);
    assert!(indices(&db).await.is_empty(), "within the interval a write starts no check");

    age(&dir);
    db.insert_batch(&[record("/r/b.ts", 2)]).await.unwrap();
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(3, 0), "the first drained write after the interval builds both");

    // Appends past 20% of the indexed rows, once the interval passes again.
    db.insert_batch(&[record("/r/c.ts", 3)]).await.unwrap();
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(3, 1), "within the interval nothing is refreshed");
    age(&dir);
    db.delete_paths(&["/r/a.ts".into()]).await.unwrap();
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(2, 0), "an index whose tail passes 20% is replaced");

    close(&dir, Duration::from_secs(10));
    age(&dir);
    db.insert_batch(&[record("/r/d.ts", 4), record("/r/e.ts", 5)]).await.unwrap();
    assert!(!running(&dir), "a closed store starts no check");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_with_rows_is_checked_at_start_and_a_paused_owner_checks_nothing() {
    let dir = temp_store("start");
    let db = WriteTable::connect(&dir).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0)]).await.unwrap();
    own(&dir, owner);
    start(&dir).await;
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(1, 0));

    let other = temp_store("paused");
    let db = WriteTable::connect(&other).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0)]).await.unwrap();
    own(&other, paused);
    start(&other).await;
    age(&other);
    db.insert_batch(&[record("/r/b.ts", 1)]).await.unwrap();
    assert!(!running(&other));
    assert!(last_check(&other).is_none());
    assert!(indices(&db).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_direct_check_records_its_time() {
    let dir = temp_store("direct");
    own(&dir, owner);
    let db = WriteTable::connect(&dir).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0)]).await.unwrap();
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(1, 0), "never checked: the first drained write checks");
    age(&dir);
    assert_eq!(db.ensure_scalar_index("path", "path_idx").await.unwrap(), "current");
    assert!(last_check(&dir).unwrap().elapsed() < MAINTENANCE_INTERVAL);
    db.insert_batch(&[record("/r/b.ts", 1)]).await.unwrap();
    assert!(!running(&dir), "the direct check restarted the interval");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_loop_checks_within_the_interval() {
    let dir = temp_store("resume");
    own(&dir, owner);
    start(&dir).await;
    let db = WriteTable::connect(&dir).await.unwrap();
    db.insert_batch(&[record("/r/a.ts", 0), record("/r/b.ts", 1)]).await.unwrap();
    settled(&dir);
    assert!(indices(&db).await.is_empty());
    resume(&dir);
    settled(&dir);
    assert_eq!(indices(&db).await, path_and_id(2, 0), "after an add or an index the check is forced");
}
