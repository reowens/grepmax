use super::codec::JsValue;
use super::coherence::{Reconciliation, reconcile_meta_entry};
use super::entry::{DOC_STATUS_REFRESH, MTIME_MS};
use super::*;

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-meta-{}-{}-{name}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("meta.lmdb")
}

fn open(name: &str) -> MetaCache {
    // The containment markers are read from GMAX_HOME and HOME/.gmax; run the
    // tests with both set to scratch folders.
    MetaCache::open(&scratch(name), false).unwrap()
}

#[test]
fn put_get_delete_round_trip() {
    let c = open("roundtrip");
    let e = MetaEntry::indexed("abc", 1733712345678.25, 120.0, 1.0, true, Some("fp/chunker-7"));
    c.put("/r/a.ts", &e, false).unwrap();
    assert_eq!(c.get("/r/a.ts").unwrap(), Some(e.clone()));
    assert_eq!(c.raw("/r/a.ts").unwrap().unwrap(), codec::encode_record(e.fields()));
    c.delete("/r/a.ts").unwrap();
    assert_eq!(c.get("/r/a.ts").unwrap(), None);
    c.delete("/r/missing.ts").unwrap();
}

#[test]
fn markdown_put_keeps_or_sets_doc_status_refresh() {
    let c = open("markdown");
    let e = MetaEntry::indexed("h1", 1.5, 10.0, 1.0, true, None);
    c.put("/r/a.md", &e, false).unwrap();
    assert_eq!(c.get("/r/a.md").unwrap().unwrap().doc_status_refresh(), None);
    c.put("/r/a.md", &e, true).unwrap();
    assert_eq!(c.get("/r/a.md").unwrap().unwrap().doc_status_refresh(), Some("indexed"));
    // A stamp without rows keeps the stored value, appended after the fields.
    let moved = e.with(MTIME_MS, JsValue::Number(2.5));
    c.put("/r/a.md", &moved, false).unwrap();
    let got = c.get("/r/a.md").unwrap().unwrap();
    assert_eq!(got.doc_status_refresh(), Some("indexed"));
    assert_eq!(got.fields().last().unwrap().0, DOC_STATUS_REFRESH);
    // Not Markdown: the entry is written as given.
    c.put("/r/a.ts", &e.with(DOC_STATUS_REFRESH, JsValue::Str("pending".into())), true).unwrap();
    assert_eq!(c.get("/r/a.ts").unwrap().unwrap().doc_status_refresh(), Some("pending"));
}

#[test]
fn doc_status_refresh_commit_marks_pending_once() {
    let c = open("refresh");
    let e = MetaEntry::indexed("h1", 1.5, 10.0, 1.0, true, None);
    c.put("/r/a.md", &e, false).unwrap();
    c.put("/r/b.md", &e, true).unwrap();
    c.put("/r/c.md", &e.with("hash", JsValue::Str("other".into())), false).unwrap();
    assert!(!c.has_doc_status_refresh("/r").unwrap());
    let files = vec![
        ("/r/a.md".to_string(), "h1".to_string()),
        ("/r/b.md".to_string(), "h1".to_string()),
        ("/r/c.md".to_string(), "h1".to_string()),
    ];
    c.commit_doc_status_refresh("/r", &files).unwrap();
    assert!(c.has_doc_status_refresh("/r").unwrap());
    assert_eq!(c.get("/r/a.md").unwrap().unwrap().doc_status_refresh(), Some("pending"));
    assert_eq!(c.get("/r/b.md").unwrap().unwrap().doc_status_refresh(), Some("indexed"));
    assert_eq!(c.get("/r/c.md").unwrap().unwrap().doc_status_refresh(), None);
    // The marker is not an entry, and a second commit changes nothing.
    assert_eq!(c.all_keys().unwrap().len(), 3);
    c.put("/r/a.md", &e, true).unwrap();
    c.commit_doc_status_refresh("/r", &files).unwrap();
    assert_eq!(c.get("/r/a.md").unwrap().unwrap().doc_status_refresh(), Some("indexed"));
}

#[test]
fn prefixes_and_generations() {
    let c = open("prefix");
    let puts: Vec<_> = ["/a/1.ts", "/a/2.ts", "/a/3.ts", "/ab/1.ts", "/b/1.ts"]
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let g = if i % 2 == 0 { Some("new") } else { None };
            (p.to_string(), MetaEntry::indexed("h", 1.5, 1.0, 1.0, true, g), false)
        })
        .collect();
    c.write(&puts, &[]).unwrap();
    let keys = c.keys_with_prefix("/a/").unwrap();
    assert_eq!(keys, ["/a/1.ts", "/a/2.ts", "/a/3.ts"]);
    let failed: HashSet<String> = ["/a/2.ts".to_string()].into();
    assert_eq!(c.count_generation("/a/", "new", &failed).unwrap(), GenerationCount { done: 2, left: 0, failed: 1 });
    assert_eq!(c.delete_prefix("/a/").unwrap(), 3);
    assert_eq!(c.all_keys().unwrap(), ["/ab/1.ts", "/b/1.ts"]);
}

#[test]
fn long_paths_with_control_characters_round_trip() {
    let c = open("control");
    let long = format!("/c/{}", "a".repeat(70));
    let e = MetaEntry::indexed("h", 1.5, 1.0, 1.0, true, None);
    let paths = [format!("{long}\x00b.ts"), format!("{long}\x01b.ts"), format!("{long}\x04b.ts"), format!("{long}/z.ts")];
    for p in &paths {
        c.put(p, &e, false).unwrap();
        assert_eq!(c.get(p).unwrap(), Some(e.clone()), "{p:?}");
    }
    assert_eq!(c.all_keys().unwrap(), paths);
    assert_eq!(c.keys_with_prefix("/c/").unwrap(), paths);
    assert_eq!(c.count_generation("/c/", "g", &HashSet::new()).unwrap(), GenerationCount { done: 0, left: 4, failed: 0 });
    assert_eq!(c.delete_prefix("/c/").unwrap(), 4);
    assert_eq!(c.entry_count().unwrap(), 0);
    // The refresh marker of a long root with a control character is found again.
    let root = format!("/m/{}\x01", "a".repeat(70));
    c.commit_doc_status_refresh(&root, &[]).unwrap();
    assert!(c.has_doc_status_refresh(&root).unwrap());
}

/// Keys an older gmax wrote for long paths, unescaped as lmdb-js writes a
/// long string: one holding a byte 1 reads as an array, one holding a byte
/// 4 reads back without it.
#[test]
fn a_legacy_long_key_is_a_miss_and_goes_when_its_path_is_written_or_deleted() {
    let c = open("legacy");
    let long = format!("/l/{}", "a".repeat(70));
    let e = MetaEntry::indexed("h", 1.5, 1.0, 1.0, true, None);
    let one = format!("{long}\x01b.ts");
    let four = format!("{long}\x04b.ts");
    let after = format!("{long}/z.ts");
    let value = encode_entry(&e).unwrap();
    let legacy = |p: &str| {
        let mut k = p.as_bytes().to_vec();
        if p.encode_utf16().next().is_none_or(|u| u < 28) {
            k.insert(0, 27);
        }
        k
    };
    c.env
        .write(|t| {
            for p in [&one, &four, &after] {
                t.put(&legacy(p), &value)?;
            }
            Ok(())
        })
        .unwrap();
    // The array key no longer stops the scan; the byte 4 one lists without it.
    assert_eq!(c.keys_with_prefix("/l/").unwrap(), [format!("{long}b.ts"), after.clone()]);
    assert_eq!(c.get(&one).unwrap(), None);
    assert_eq!(c.get(&four).unwrap(), None);
    assert_eq!(c.get(&after).unwrap(), Some(e.clone()));
    c.put(&one, &e, false).unwrap();
    c.delete(&four).unwrap();
    assert_eq!(c.all_keys().unwrap(), [one.clone(), after.clone()]);
    assert_eq!(c.entry_count().unwrap(), 2);
    // A path holding a byte 4 before a byte 0 to 4 could be another path's
    // new key, so its unescaped form is left alone.
    let other = format!("{long}\x01c.ts");
    let twin = format!("{long}\x04\x01c.ts");
    c.put(&other, &e, false).unwrap();
    c.delete(&twin).unwrap();
    assert_eq!(c.get(&other).unwrap(), Some(e.clone()));
}

#[test]
fn many_entries_grow_the_map() {
    let c = open("grow");
    let puts: Vec<_> = (0..20_000)
        .map(|i| (format!("/r/dir{}/file{i}.ts", i % 97), MetaEntry::indexed(&format!("{i:064x}"), 1.7e12 + i as f64, i as f64, 1.0, i % 3 == 0, None), false))
        .collect();
    for chunk in puts.chunks(1000) {
        c.write(chunk, &[]).unwrap();
    }
    assert_eq!(c.entry_count().unwrap(), 20_000);
    assert_eq!(c.get("/r/dir5/file5.ts").unwrap(), Some(puts[5].1.clone()));
}

#[test]
fn reopening_reads_what_was_written() {
    let path = scratch("reopen");
    let e = MetaEntry::indexed("h", 1.5, 1.0, 1.0, false, Some("g"));
    {
        let c = MetaCache::open(&path, false).unwrap();
        c.put("/r/a.ts", &e, false).unwrap();
    }
    let c = MetaCache::open(&path, true).unwrap();
    assert!(c.is_read_only());
    assert_eq!(c.get("/r/a.ts").unwrap(), Some(e.clone()));
    assert!(c.put("/r/a.ts", &e, false).is_err());
}

#[test]
fn a_missing_cache_does_not_open_read_only() {
    let path = scratch("missing");
    assert!(MetaCache::open(&path, true).is_err());
}

#[test]
fn a_long_value_is_stored_compressed() {
    let c = open("compress");
    let e = MetaEntry::indexed("h", 1.5, 1.0, 1.0, true, Some(&"g".repeat(1100)));
    c.put("/r/a.ts", &e, false).unwrap();
    assert_eq!(c.raw("/r/a.ts").unwrap().unwrap()[0], 254);
    assert_eq!(c.get("/r/a.ts").unwrap(), Some(e));
}

#[test]
fn reconcile_follows_cache_coherence() {
    let e = MetaEntry::indexed("h", 1.5, 1.0, 1.0, true, Some("g1"));
    assert_eq!(reconcile_meta_entry("/r/a.ts", Some(&e), true, None), Reconciliation::Current);
    assert_eq!(reconcile_meta_entry("/r/a.ts", Some(&e), true, Some("g1")), Reconciliation::Current);
    assert_eq!(
        reconcile_meta_entry("/r/a.ts", Some(&e), true, Some("g2")),
        Reconciliation::Reprocess { must_rewrite_vectors: true }
    );
    assert_eq!(
        reconcile_meta_entry("/r/a.ts", None, true, None),
        Reconciliation::Reprocess { must_rewrite_vectors: true }
    );
    let old = MetaEntry::from_fields(vec![
        ("hash".into(), JsValue::Str("h".into())),
        ("mtimeMs".into(), JsValue::Number(1.5)),
        ("size".into(), JsValue::Number(1.0)),
    ]);
    match reconcile_meta_entry("/r/a.ts", Some(&old), true, None) {
        Reconciliation::Stamp(s) => {
            assert_eq!(s.hash_version(), Some(1.0));
            assert_eq!(s.has_vectors(), Some(true));
            assert_eq!(s.fields().len(), 5);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        reconcile_meta_entry("/r/a.md", Some(&old), true, None),
        Reconciliation::Reprocess { must_rewrite_vectors: false }
    );
}

#[test]
fn a_secondary_store_writes_with_its_own_autostart_off() {
    let root = scratch("secondary").parent().unwrap().to_path_buf();
    let (shared, global) = (root.join("shared"), root.join("store"));
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::create_dir_all(&global).unwrap();
    let quarantined = Some("store mutations are quarantined while daemon autostart is disabled".to_string());
    assert_eq!(denied_reason(&shared, &global, true, true), None);
    assert_eq!(denied_reason(&shared, &global, true, false), quarantined);
    std::fs::write(global.join("autostart-disabled"), "").unwrap();
    assert_eq!(denied_reason(&shared, &global, true, true), quarantined);
    std::fs::remove_dir_all(&root).unwrap();
}
