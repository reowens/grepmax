//! The refresh case of `tests/markdown-status.test.ts` on a real LMDB cache
//! and store: a store without the column is an error, an interrupted scan
//! leaves the marker unset, a full scan marks the right files once.

use super::*;
use crate::meta::MetaEntry;
use crate::write::table::{TABLE_NAME, build_schema};
use arrow_schema::{Field, Schema};
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-md-refresh-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("repo")).unwrap();
    dir
}

#[tokio::test]
async fn commits_targeted_refresh_work_once() {
    let dir = scratch("once");
    let root = dir.join("repo").to_str().unwrap().to_string();
    let meta = MetaCache::open(&dir.join("meta.lmdb"), false).unwrap();
    let files: &[(&str, Option<&str>, bool)] = &[
        // (name, content or missing, written with rows)
        ("retired.md", Some("---\nstatus: outdated\n---\n# Retired"), false),
        ("current.mdx", Some("# Current\nstatus: deprecated"), false),
        ("sample.txt", Some("---\nstatus: archived\n---\n"), false),
        ("gone.md", None, false),
        ("indexed.md", Some("---\nstatus: archived\n---\n"), true),
        ("unstored.md", Some("---\nstatus: archived\n---\n"), false),
    ];
    let mut cached = Vec::new();
    for (name, content, rows) in files {
        let path = format!("{root}/{name}");
        if let Some(c) = content {
            std::fs::write(&path, c).unwrap();
        }
        meta.put(&path, &MetaEntry::indexed(&format!("h-{name}"), 1.5, 10.0, 1.0, true, None), *rows).unwrap();
        cached.push(path);
    }
    cached.sort();
    let stored = |p: &str| !p.ends_with("unstored.md");
    let policy = ProjectFilePolicy::new(&root);
    let pending = |name: &str| meta.get(&format!("{root}/{name}")).unwrap().unwrap().doc_status_refresh().map(str::to_string);

    // A store without the column.
    let old_store = dir.join("old-store");
    let old = WriteTable::connect(old_store.to_str().unwrap()).await.unwrap();
    let fields: Vec<Field> =
        build_schema(old.vector_dim).fields().iter().filter(|f| f.name() != "doc_status").map(|f| f.as_ref().clone()).collect();
    old.db.create_empty_table(TABLE_NAME, Arc::new(Schema::new(fields))).execute().await.unwrap();
    let mut state = WalkState::default();
    let err = refresh_markdown_doc_status(&policy, &meta, &old, &cached, &stored, &mut state, &|| false).await.unwrap_err();
    assert!(err.to_string().contains("requires the doc_status column"), "{err}");
    assert!(!meta.has_doc_status_refresh(&root).unwrap());

    let store = dir.join("store");
    let db = WriteTable::connect(store.to_str().unwrap()).await.unwrap();
    db.ensure_table().await.unwrap();
    assert!(has_doc_status_column(&db).await.unwrap());

    // Interrupted after the first candidate.
    let calls = Cell::new(0);
    let aborted = || {
        calls.set(calls.get() + 1);
        calls.get() > 2
    };
    refresh_markdown_doc_status(&policy, &meta, &db, &cached, &stored, &mut state, &aborted).await.unwrap();
    assert!(!meta.has_doc_status_refresh(&root).unwrap());
    assert_eq!(pending("retired.md"), None);

    refresh_markdown_doc_status(&policy, &meta, &db, &cached, &stored, &mut state, &|| false).await.unwrap();
    assert!(state.errors.is_empty(), "{:?}", state.errors);
    assert!(meta.has_doc_status_refresh(&root).unwrap());
    assert_eq!(pending("retired.md").as_deref(), Some("pending"));
    assert_eq!(pending("gone.md").as_deref(), Some("pending"));
    assert_eq!(pending("current.mdx"), None);
    assert_eq!(pending("sample.txt"), None);
    assert_eq!(pending("indexed.md").as_deref(), Some("indexed"));
    assert_eq!(pending("unstored.md"), None);

    // The marker is set: a later run reads nothing.
    std::fs::write(format!("{root}/current.mdx"), "---\nstatus: archived\n---\n").unwrap();
    refresh_markdown_doc_status(&policy, &meta, &db, &cached, &stored, &mut state, &|| false).await.unwrap();
    assert_eq!(pending("current.mdx"), None);
    let _ = std::fs::remove_dir_all(&dir);
}
