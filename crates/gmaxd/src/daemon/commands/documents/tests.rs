use super::contract::{self, *};
use super::handler::{self, Deps, Row};
use crate::meta::MetaEntry;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A temp folder holding a gmax home (`data/`) and a project (`repo/`).
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gmaxd-documents-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::create_dir_all(dir.join("repo/docs/deep")).unwrap();
        std::fs::write(dir.join("repo/README.md"), "# r\n").unwrap();
        std::fs::write(dir.join("repo/docs/guide.MD"), "# g\n").unwrap();
        std::fs::write(dir.join("repo/notes.txt"), "n\n").unwrap();
        let dir = PathBuf::from(contract::realpath(&dir.to_string_lossy()).unwrap());
        let f = Fixture { dir };
        f.registry(json!([{"root": f.repo(), "name": "repo", "status": "indexed", "lastIndexed": "2026-12-09T17:04:44.544Z"}]));
        f
    }
    fn home(&self) -> String {
        self.dir.join("data").to_string_lossy().into_owned()
    }
    fn repo(&self) -> String {
        self.dir.join("repo").to_string_lossy().into_owned()
    }
    fn path(&self, rel: &str) -> String {
        format!("{}/{rel}", self.repo())
    }
    fn registry(&self, v: Value) {
        std::fs::write(self.dir.join("data/projects.json"), v.to_string()).unwrap();
    }
    fn stores(&self) -> PathBuf {
        self.dir.join("stores.json")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Fake<'a> {
    f: &'a Fixture,
    state: String,
    embedding: String,
    meta: HashMap<String, MetaEntry>,
    rows: Vec<Row>,
    filters: RefCell<Vec<String>>,
}

impl<'a> Fake<'a> {
    fn new(f: &'a Fixture) -> Self {
        Fake {
            f,
            state: "ready".into(),
            embedding: "ready".into(),
            meta: HashMap::new(),
            rows: Vec::new(),
            filters: RefCell::new(Vec::new()),
        }
    }
}

impl Deps for Fake<'_> {
    fn home(&self) -> String {
        self.f.home()
    }
    fn stores_file(&self) -> PathBuf {
        self.f.stores()
    }
    fn secondary_store(&self) -> bool {
        false
    }
    fn state(&self) -> String {
        self.state.clone()
    }
    fn generation(&self) -> Option<f64> {
        Some(1.0)
    }
    fn embedding_state(&self, _: &str) -> Result<String, Fail> {
        Ok(self.embedding.clone())
    }
    fn meta(&self, file: &str) -> Result<Option<MetaEntry>, Fail> {
        Ok(self.meta.get(file).cloned())
    }
    fn query_state(&self) -> String {
        "ready".into()
    }
    fn encode(&self, _: &str) -> Result<Vec<f32>, Fail> {
        Ok(vec![0.5; 4])
    }
    async fn vector_search(&self, _: Vec<f32>, filter: String, limit: usize, _: Duration) -> Result<Vec<Row>, Fail> {
        assert_eq!(limit, 50);
        self.filters.borrow_mut().push(filter);
        Ok(self.rows.clone())
    }
    fn index_state(&self, _: &str) -> Value {
        json!({"indexing": false, "pendingFiles": 0, "queue": {"live": 0}, "watcherMode": "native"})
    }
    fn last_indexed(&self, _: &str) -> Result<Option<Value>, Fail> {
        Ok(Some(json!("2026-12-09T17:04:44.544Z")))
    }
}

fn request(f: &Fixture, cmd: &str, extra: Value) -> Map<String, Value> {
    let mut m = json!({
        "cmd": cmd, "contractVersion": 1, "checkout": f.repo(), "projectRoot": f.repo(),
        "store": format!("{}/lancedb", f.home()), "generation": 1,
    })
    .as_object()
    .unwrap()
    .clone();
    for (k, v) in extra.as_object().unwrap() {
        m.insert(k.clone(), v.clone());
    }
    m
}

fn run(deps: &Fake, cmd: &Map<String, Value>) -> Value {
    tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(handler::handle(deps, cmd))
}

fn entry(hash: &str, vectors: bool) -> MetaEntry {
    MetaEntry::indexed(hash, 1765300000123.0, 4.0, 1.0, vectors, None)
}

const H: &str = "7b875e72d794e762d6557249ca17e0d10fea0a16e389be3d2b6d3af03fad6cdd";

#[test]
fn a_state_no_one_names_is_search_unavailable() {
    assert_eq!(failure("busy"), json!({"ok": false, "state": "busy"}));
    assert_eq!(failure("io: No such file"), json!({"ok": false, "state": "search_unavailable"}));
}

#[test]
fn trim_and_length_are_javascript_s() {
    assert_eq!(contract::realpath("").ok(), contract::realpath(".").ok());
    assert!(js_blank(" \u{FEFF}\t\u{3000}"));
    assert!(!js_blank("\u{85}"));
    assert_eq!(js_len("a\u{1F600}"), 3);
}

#[test]
fn indexed_at_matches_v8_date_parse() {
    // Each case's Date.parse answer, read from Node 2026-12-09.
    let cases = [
        ("2026-12-09", true),
        ("2026-13-09", false),
        ("2026-02-31", true),
        ("2026-02-32", false),
        ("2026-00-01", false),
        ("2026-01-00", false),
        ("0000-01-01", true),
        ("2026-12-09T17:04:44.544Z", true),
        ("2026-12-09T17:04Z", true),
        ("2026-12-09T17Z", false),
        ("2026-12-09T1:2Z", false),
        ("2026-12-09T17:04:44.5444444Z", true),
        ("2026-12-09T24:00Z", true),
        ("2026-12-09T24:00:01Z", false),
        ("2026-12-09T24:00:00.000Z", true),
        ("2026-12-09T24:00:00.001Z", false),
        ("2026-12-09T23:60Z", false),
        ("2026-12-09T23:59:60Z", false),
        ("2026-12-09T17:04:44+01:00", true),
        ("2026-12-09T17:04:44+25:00", false),
        ("2026-12-09T17:04+24:00", false),
        ("2026-12-09T17:04:44+01:60", false),
        ("2026-12-09T17:04:44.Z", false),
        ("2026-12-09T17.04Z", false),
        ("2026-12-09T170444Z", false),
        ("2026-12-09T17:04:44:11Z", false),
        ("2026-12-09T.5Z", false),
        ("2026-12-09T17:04:44", false),
    ];
    for (s, ok) in cases {
        assert_eq!(indexed_at(Some(&json!(s))).is_some(), ok, "{s}");
    }
    assert_eq!(indexed_at(Some(&json!(5))), None);
}

#[test]
fn index_state_keeps_node_s_allowlist_and_order() {
    // Each answer is documentIndexState's, read from Node 2026-12-09.
    let cases = [
        (json!({}), r#"{"degraded":true}"#),
        (json!(null), r#"{"degraded":true}"#),
        (json!([1]), r#"{"degraded":true}"#),
        (
            json!({"indexing":false,"pendingFiles":3,"watcherMode":"native","lastReconciledAt":5}),
            r#"{"indexing":false,"pendingFiles":3,"lastReconciledAt":5,"watcherMode":"native"}"#,
        ),
        (json!({"pendingFiles":-1,"indexing":true}), r#"{"indexing":true,"degraded":true}"#),
        (
            json!({"catchupMs":1.5,"watcherMode":"weird","indexing":false,"degraded":false,"queue":{"a":1}}),
            r#"{"indexing":false,"degraded":true,"catchupMs":1.5}"#,
        ),
        (
            json!({"indexing":false,"watcherReason":"x","overflowCount":2.5,"verifying":null}),
            r#"{"indexing":false,"watcherReason":"x","degraded":true}"#,
        ),
    ];
    for (input, want) in cases {
        assert_eq!(index_state(&input).to_string(), want, "{input}");
    }
}

#[test]
fn the_filter_is_node_s_text() {
    let got = document_filter(&["/a/b".into(), "/c/d/".into(), "/e/it's".into()]);
    assert_eq!(
        got,
        "((path = '/a/b' OR (path >= '/a/b/' AND path < '/a/b/\u{ffff}')) OR (path = '/c/d/' OR (path >= '/c/d/' AND path < '/c/d/\u{ffff}')) OR (path = '/e/it''s' OR (path >= '/e/it''s/' AND path < '/e/it''s/\u{ffff}'))) AND lower(path) LIKE '%.md'"
    );
}

#[test]
fn the_context_is_the_longest_registered_root_holding_the_checkout() {
    let f = Fixture::new("context");
    let docs = f.path("docs");
    f.registry(json!([
        {"root": f.repo(), "status": "indexed", "lastIndexed": "2026-12-09"},
        {"root": docs, "status": "error"},
        {"root": "relative", "status": "indexed"},
        {"root": f.path("gone"), "status": "indexed"},
        null, 5,
    ]));
    let ctx = select_context(&f.home(), &f.path("docs/deep"), &f.stores(), false).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((ctx.root.as_str(), ctx.last_indexed.as_deref()), (f.repo().as_str(), Some("2026-12-09")));
    assert_eq!(ctx.store, format!("{}/lancedb", f.home()));
    f.registry(json!([{"root": f.repo(), "status": "indexed"}, {"root": docs, "status": "indexed"}]));
    assert_eq!(select_context(&f.home(), &f.path("docs/deep"), &f.stores(), false).ok().map(|c| c.root), Some(docs.clone()));
    assert_eq!(select_context(&f.home(), &f.dir.to_string_lossy(), &f.stores(), false).err().as_deref(), Some("no_index"));
    assert_eq!(select_context(&f.home(), &f.repo(), &f.stores(), true).err().as_deref(), Some("store_unavailable"));
    std::fs::write(f.stores(), json!({"stores": [{"prefix": f.path("docs"), "home": "/x"}]}).to_string()).unwrap();
    assert_eq!(select_context(&f.home(), &f.path("docs/deep"), &f.stores(), false).err().as_deref(), Some("store_unavailable"));
    assert!(select_context(&f.home(), &f.repo(), &f.stores(), false).is_ok());
    std::fs::write(f.dir.join("data/projects.json"), "{").unwrap();
    assert_eq!(select_context(&f.home(), &f.repo(), &f.stores(), false).err().as_deref(), Some("no_index"));
}

#[test]
fn status_reports_coverage_with_hashes_from_the_byte_digest() {
    let f = Fixture::new("status");
    let mut deps = Fake::new(&f);
    deps.meta.insert(f.path("README.md"), entry(H, true));
    deps.meta.insert(f.path("docs/guide.MD"), entry("not-a-digest", true));
    let paths = json!([f.path("README.md"), f.path("README.md"), f.path("docs/guide.MD"), f.path("docs/missing.md")]);
    let got = run(&deps, &request(&f, "documents.status", json!({ "paths": paths })));
    let want = json!({
        "ok": true, "root": f.repo(), "store": format!("{}/lancedb", f.home()), "generation": 1,
        "embeddingReady": true, "queryState": "ready", "lastIndexed": "2026-12-09T17:04:44.544Z",
        "indexState": {"indexing": false, "pendingFiles": 0, "watcherMode": "native"},
        "covered": [
            {"path": f.path("README.md"), "hash": H, "hashAlgorithm": "sha256-bytes", "indexedMtimeMs": 1765300000123u64},
            {"path": f.path("docs/guide.MD"), "indexedMtimeMs": 1765300000123u64},
        ],
        "coverage": {"requested": 3, "indexed": 2, "partial": true},
    });
    assert_eq!(got.to_string(), want.to_string());
}

#[test]
fn status_refuses_paths_outside_the_rules() {
    let f = Fixture::new("refuse");
    let deps = Fake::new(&f);
    let state = |extra: Value| run(&deps, &request(&f, "documents.status", extra))["state"].clone();
    assert_eq!(state(json!({"paths": ["README.md"]})), json!("no_coverage"));
    assert_eq!(state(json!({"paths": [f.path("notes.txt")]})), json!("no_coverage"));
    assert_eq!(state(json!({"paths": [f.path("docs")]})), json!("no_coverage"));
    assert_eq!(state(json!({"paths": ["/etc/hosts"]})), json!("no_coverage"));
    assert_eq!(state(json!({"paths": [format!("{}/elsewhere/x.md", f.dir.display())]})), json!("no_coverage"));
    assert_eq!(state(json!({"paths": "x"})), json!("no_coverage"));
    assert_eq!(state(json!({"contractVersion": 99, "paths": []})), json!("unsupported_tool"));
    assert_eq!(state(json!({"generation": 2, "paths": []})), json!("embedding_mismatch"));
    assert_eq!(state(json!({"store": "/elsewhere", "paths": []})), json!("store_unavailable"));
    assert_eq!(state(json!({"checkout": 5, "paths": []})), json!("no_index"));
    assert_eq!(state(json!({"checkout": "/no/such/dir", "paths": []})), json!("search_unavailable"));
    let ok = run(&deps, &request(&f, "documents.status", json!({"contractVersion": 1.0, "generation": 1.0, "paths": []})));
    assert_eq!(ok["coverage"], json!({"requested": 0, "indexed": 0, "partial": false}));
    let mut busy = Fake::new(&f);
    busy.state = "host_pressure".into();
    assert_eq!(run(&busy, &request(&f, "documents.status", json!({"paths": []})))["state"], json!("host_pressure"));
    let mut stale = Fake::new(&f);
    stale.embedding = "embedding_mismatch".into();
    assert_eq!(run(&stale, &request(&f, "documents.status", json!({"paths": []})))["state"], json!("embedding_mismatch"));
}

fn row(path: &str, start: Value, end: Value, distance: Value) -> Row {
    json!({"path": path, "start_line": start, "end_line": end, "_distance": distance}).as_object().unwrap().clone()
}

#[test]
fn search_keeps_valid_markdown_rows_under_the_prefixes() {
    let f = Fixture::new("search");
    let mut deps = Fake::new(&f);
    deps.meta.insert(f.path("README.md"), entry(H, true));
    deps.meta.insert(f.path("docs/guide.MD"), entry(H, false));
    deps.rows = vec![
        row(&f.path("README.md"), json!(0), json!(8), json!(0.25)),
        row(&f.path("docs/guide.MD"), json!(2), json!(4), json!(-0.5)),
        row(&f.path("notes.txt"), json!(0), json!(1), json!(0.1)),
        row(&f.path("docs/missing.md"), json!(0), json!(1), json!(0.1)),
        row(&f.path("README.md"), json!(5), json!(4), json!(0.1)),
        row(&f.path("README.md"), json!(1.5), json!(4), json!(0.1)),
        row(&f.path("README.md"), json!(1), json!(4), Value::Null),
        row("/elsewhere/README.md", json!(0), json!(1), json!(0.1)),
    ];
    let got = run(&deps, &request(&f, "documents.search", json!({"query": "add numbers", "prefixes": [f.repo()]})));
    let want = json!({
        "ok": true, "root": f.repo(), "store": format!("{}/lancedb", f.home()), "generation": 1,
        "indexState": {"indexing": false, "pendingFiles": 0, "watcherMode": "native"},
        "matches": [
            {"path": f.path("README.md"), "startLine": 1, "endLine": 9, "score": 0.8, "hash": H, "hashAlgorithm": "sha256-bytes"},
            {"path": f.path("docs/guide.MD"), "startLine": 3, "endLine": 5, "score": 1},
        ],
        "retrieval": "dense", "candidateLimit": 50,
    });
    assert_eq!(got.to_string(), want.to_string());
    assert_eq!(deps.filters.borrow()[0], document_filter(&[f.repo()]));
}

#[test]
fn search_refuses_bad_queries_and_prefixes() {
    let f = Fixture::new("search-refuse");
    let deps = Fake::new(&f);
    let state = |extra: Value| run(&deps, &request(&f, "documents.search", extra))["state"].clone();
    assert_eq!(state(json!({"query": " \u{FEFF} ", "prefixes": [f.repo()]})), json!("search_unavailable"));
    assert_eq!(state(json!({"query": "x".repeat(501), "prefixes": [f.repo()]})), json!("search_unavailable"));
    assert_eq!(state(json!({"query": "\u{85}", "prefixes": [f.repo()]})).as_str(), None);
    assert_eq!(state(json!({"query": "x", "prefixes": []})), json!("no_coverage"));
    assert_eq!(state(json!({"query": "x", "prefixes": ["/etc"]})), json!("no_coverage"));
    assert_eq!(state(json!({"query": "x"})), json!("no_coverage"));
    assert_eq!(state(json!({"contractVersion": 99, "query": "x", "prefixes": [f.repo()]})), json!("unsupported_tool"));
    assert!(Path::new(&f.repo()).exists());
}
