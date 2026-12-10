use super::*;
use std::path::PathBuf;
use crate::walk::watch::recovery::ScanOutcome;

/// Values lmdb-js 3.5.12 stored with `compression: true` for each call
/// site's field order, pid 4242 and time 1796887186784
/// (`~/.local/state/gmax-handover/r6-3p/node-bytes.mjs`).
const NODE_TERMINAL: &str = "d4724096a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573a96c6173744572726f72ad6c617374486561727462656174cd1092ab2f722f7465726d696e616ccb427a25ed28d60000a86465677261646564d925322066696c6528732920657868617573746564206175746f6d617469632072657472696573cb427a25ed28d60000";
const NODE_INCOMPLETE: &str = "d4724096a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174a96c6173744572726f72cd1092ad2f722f696e636f6d706c657465cb427a25ed28d60000a86465677261646564cb427a25ed28d60000b931207363616e207061746828732920696e636f6d706c657465";
const NODE_SETTLED: &str = "d4724096a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174ab6c6173745265696e646578cd1092aa2f722f736574746c6564cb427a25ed28d60000a87761746368696e67cb427a25ed28d60000cb427a25ed28d5b000";
const NODE_PLAIN: &str = "d4724095a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174cd1092a82f722f706c61696ecb427a25ed28d60000a773796e63696e67cb427a25ed28d60000";
const NODE_DAEMON: &str = "d4724095a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174cd1092aa5f5f6461656d6f6e5f5fcb427a25ed28d60000a87761746368696e67cb427a25ed28d60000";
/// A standalone watcher's entry, with its nested `indexState`.
const NODE_STANDALONE: &str = "d4724097a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174aa696e6465785374617465ac696e64657853746174654174cc4dad2f722f7374616e64616c6f6e65cb427a25ed28d60000a87761746368696e67cb427a25ed28d60000d4724193a8696e646578696e67ac70656e64696e6746696c6573a57175657565c200d4724291a46c69766501cb427a25ed28d60000";
const T: f64 = 1796887186784.0;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn temp(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-watchers-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn reg<'a>(root: &'a str, status: &'static str, last_error: Option<&str>, error_first: bool, last_reindex: Option<f64>) -> Registration<'a> {
    Registration { root, status, last_error: last_error.map(str::to_string), error_first, last_reindex }
}

#[test]
fn each_call_site_stores_nodes_bytes() {
    let dir = temp("bytes");
    let store = WatcherStore::open_at(&dir.join("watchers.lmdb"), 4242.0).unwrap();
    let cases = [
        (reg("/r/terminal", "degraded", Some("2 file(s) exhausted automatic retries"), true, None), NODE_TERMINAL),
        (reg("/r/incomplete", "degraded", Some("1 scan path(s) incomplete"), false, None), NODE_INCOMPLETE),
        (reg("/r/settled", "watching", None, false, Some(T - 5.0)), NODE_SETTLED),
        (reg("/r/plain", "syncing", None, false, None), NODE_PLAIN),
    ];
    for (r, node) in &cases {
        assert_eq!(hex(&codec::encode_record(&store.fields(r, T))), *node, "{}", r.root);
    }
    let daemon = decode::entry(&codec::encode_key(DAEMON_KEY).unwrap(), &unhex(NODE_DAEMON)).unwrap();
    store.register_daemon().unwrap();
    let mine = store.env.read(|t| Ok(t.get(&codec::encode_key(DAEMON_KEY)?)?.map(<[u8]>::to_vec))).unwrap().unwrap();
    let mine = decode::entry(&codec::encode_key(DAEMON_KEY).unwrap(), &mine).unwrap();
    let names = |i: &WatcherInfo| i.fields.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
    assert_eq!(names(&mine), names(&daemon));
    assert_eq!(mine.pid(), Some(4242.0));
}

#[test]
fn a_standalone_entry_gives_its_leading_fields() {
    let info = decode::entry(&codec::encode_key("/r/standalone").unwrap(), &unhex(NODE_STANDALONE)).unwrap();
    assert!(!decode::complete(&unhex(NODE_STANDALONE)));
    assert_eq!(info.pid(), Some(77.0));
    assert_eq!(info.status(), Some("watching"));
    assert_eq!(info.fields.len(), 5);
}

fn get(store: &WatcherStore, key: &str) -> Option<WatcherInfo> {
    let k = codec::encode_key(key).unwrap();
    store.env.read(|t| Ok(t.get(&k)?.and_then(|v| decode::entry(&k, v)))).unwrap()
}

fn put_fields(store: &WatcherStore, key: &str, fields: &[(String, JsValue)]) {
    let (k, v) = store.encode(key, fields).unwrap();
    store.env.write(|t| t.put(&k, &v)).unwrap();
}

fn field<'a>(info: &'a WatcherInfo, name: &str) -> Option<&'a JsValue> {
    info.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

#[test]
fn heartbeat_list_unregister_and_the_startup_check() {
    let dir = temp("life");
    let me = std::process::id() as f64;
    let store = WatcherStore::open_at(&dir.join("watchers.lmdb"), me).unwrap();
    store.assert_standalone_watchers_stopped().unwrap();
    store.register_daemon().unwrap();
    // An entry of this process with an old heartbeat, and a dead process's
    // (a pid above any pid_max, so kill answers ESRCH).
    let old = store.fields(&reg("/r/a", "watching", None, false, None), 1000.0);
    put_fields(&store, "/r/a", &old);
    let mut dead = store.fields(&reg("/r/dead", "syncing", None, false, None), 2000.0);
    dead[0].1 = JsValue::Number(999_999_999.0);
    put_fields(&store, "/r/dead", &dead);

    let all: Vec<String> = store.list(true).unwrap().into_iter().map(|w| w.key).collect();
    assert_eq!(all, ["/r/a", "/r/dead"]);
    let refused = store.assert_standalone_watchers_stopped().unwrap_err().to_string();
    assert_eq!(
        refused,
        format!("Standalone watchers are still registered (PIDs: {me}); startup refused. Stop the owned watchers explicitly before starting the daemon.")
    );

    store.heartbeat().unwrap();
    let a = get(&store, "/r/a").unwrap();
    assert_eq!(field(&a, "startTime"), Some(&JsValue::Number(1000.0)));
    assert!(matches!(field(&a, "lastHeartbeat"), Some(JsValue::Number(t)) if *t > 1000.0));
    assert_eq!(a.fields.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["pid", "projectRoot", "startTime", "status", "lastHeartbeat"]);
    assert_eq!(field(&get(&store, "/r/dead").unwrap(), "lastHeartbeat"), Some(&JsValue::Number(2000.0)));

    // listWatchers() prunes the dead entry and keeps the live one.
    let alive: Vec<String> = store.list(false).unwrap().into_iter().map(|w| w.key).collect();
    assert_eq!(alive, ["/r/a"]);
    assert!(get(&store, "/r/dead").is_none());

    store.unregister_root("/r/a");
    store.unregister_root("/r/never");
    assert!(get(&store, DAEMON_KEY).is_some());
    store.unregister_daemon();
    assert!(store.list(true).unwrap().is_empty() && get(&store, DAEMON_KEY).is_none());
    store.assert_standalone_watchers_stopped().unwrap();
}

#[test]
fn the_recorder_registers_as_watcher_manager_does() {
    let dir = temp("recorder");
    let store = Arc::new(WatcherStore::open_at(&dir.join("watchers.lmdb"), 4242.0).unwrap());
    let health = Arc::new(ProjectHealth::new("/r/w"));
    let rec = Recorder::new(health.clone(), store.clone());
    let now = |store: &WatcherStore| get(store, "/r/w").unwrap();
    let shape = |i: &WatcherInfo| {
        let names: Vec<&str> = i.fields.iter().map(|(k, _)| k.as_str()).collect();
        (i.status().unwrap_or_default().to_string(), field(i, "lastError").cloned(), names.join(","))
    };
    let base = "pid,projectRoot,startTime,status,lastHeartbeat";

    rec.store(vec![StoreEvent::Subscribed { busy: false }]);
    assert_eq!(shape(&now(&store)), ("watching".into(), None, base.into()));
    rec.store(vec![StoreEvent::Activity]);
    assert_eq!(shape(&now(&store)).0, "syncing");

    rec.store(vec![StoreEvent::TerminalFailure("/r/w/x".into())]);
    let s = shape(&now(&store));
    assert_eq!(s.0, "degraded");
    assert_eq!(s.1, Some(JsValue::Str("1 file(s) exhausted automatic retries".into())));
    assert_eq!(s.2, "pid,projectRoot,startTime,status,lastError,lastHeartbeat");
    // A success of a file that never failed registers nothing; of the failed one, watching.
    let before = now(&store);
    rec.store(vec![StoreEvent::PathSuccess("/r/w/y".into())]);
    assert_eq!(now(&store), before);
    rec.store(vec![StoreEvent::Activity, StoreEvent::PathSuccess("/r/w/x".into())]);
    assert_eq!(shape(&now(&store)), ("watching".into(), None, base.into()));

    health.catchup_finished(ScanOutcome::Incomplete, 1, 2);
    rec.store(vec![StoreEvent::Scanned { complete: false, errors: 1 }]);
    let s = shape(&now(&store));
    assert_eq!((s.0.as_str(), s.1), ("degraded", Some(JsValue::Str("1 scan path(s) incomplete".into()))));
    assert_eq!(s.2, format!("{base},lastError"));

    // An incomplete last scan keeps a settled batch degraded; its reindex time follows.
    rec.store(vec![StoreEvent::Reindex, StoreEvent::BatchSettled { pending: 3 }]);
    let s = shape(&now(&store));
    assert_eq!((s.0.as_str(), s.2), ("degraded", format!("{base},lastReindex")));
    health.catchup_finished(ScanOutcome::Complete, 3, 4);
    rec.store(vec![StoreEvent::BatchSettled { pending: 3 }]);
    assert_eq!(shape(&now(&store)).0, "syncing");
    rec.store(vec![StoreEvent::TerminalFailure("/r/w/z".into()), StoreEvent::Scanned { complete: true, errors: 0 }]);
    let s = shape(&now(&store));
    assert_eq!((s.0.as_str(), s.1), ("degraded", Some(JsValue::Str("1 file(s) exhausted automatic retries".into()))));
    assert_eq!(s.2, format!("{base},lastError"));
}

/// `node-lz4.mjs`'s `lastError` of `n` characters: a repeated phrase, or an
/// LCG's printable characters that LZ4 cannot shrink.
fn long_error(kind: char, n: usize) -> String {
    if kind == 'p' {
        return "1 scan path(s) incomplete; ".repeat(n / 27 + 1)[..n].to_string();
    }
    let mut x: u32 = 7;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
            char::from(33 + ((x >> 16) % 94) as u8)
        })
        .collect()
}

#[test]
fn long_values_are_stored_as_lmdb_js_compresses_them() {
    let dir = temp("lz4");
    let store = WatcherStore::open_at(&dir.join("watchers.lmdb"), 4242.0).unwrap();
    let mut compressed = 0;
    for line in include_str!("node-lz4.txt").lines() {
        let (key, node) = line.split_once(' ').unwrap();
        let fields = if key.starts_with("/r/d") {
            store.fields(&reg(key, "watching", None, false, None), T)
        } else {
            let size: usize = key[4..].parse().unwrap();
            let error = long_error(key.as_bytes()[3] as char, size - 95 - key.len());
            store.fields(&reg(key, "degraded", Some(&error), true, None), T)
        };
        let (_, mine) = store.encode(key, &fields).unwrap();
        assert_eq!(hex(&mine), node, "{key}");
        compressed += usize::from(mine[0] == 254);
        let k = codec::encode_key(key).unwrap();
        assert_eq!(decode::entry(&k, &unhex(node)).unwrap().fields, fields, "{key}");
        put_fields(&store, key, &fields);
        assert_eq!(get(&store, key).unwrap().fields, fields);
    }
    assert_eq!(compressed, 7);
    // The heartbeat rewrites a compressed entry whole.
    store.heartbeat().unwrap();
    let p = get(&store, "/r/p1500").unwrap();
    assert_eq!(p.fields.len(), 6);
    assert!(matches!(field(&p, "lastHeartbeat"), Some(JsValue::Number(t)) if *t > T));
}
