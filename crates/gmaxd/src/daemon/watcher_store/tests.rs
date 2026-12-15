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
    let nested = info.nested.expect("the nested reader reads it whole").to_json();
    assert_eq!(nested["indexState"], serde_json::json!({"indexing": false, "pendingFiles": 0, "queue": {"live": 1}}));
    assert_eq!(nested["indexStateAt"].as_f64(), Some(T));
}

/// Where msgpackr throws, the nested reader gives its message; values it
/// reads that have a printed form read too.
#[test]
fn the_nested_reader_gives_msgpackrs_error() {
    let whole = unhex(NODE_STANDALONE);
    let err = |b: &[u8]| decode::read_nested(b).unwrap_err();
    assert_eq!(err(&whole[..whole.len() - 4]).as_deref(), Some("Error: Unexpected end of MessagePack data"));
    // Cut at a value's first byte: the last field, `indexStateAt`, is 9 bytes.
    assert_eq!(err(&whole[..whole.len() - 9]).as_deref(), Some("Error: Unexpected end of MessagePack data"));
    let mut trailing = whole.clone();
    trailing.push(0xc0);
    assert!(err(&trailing).unwrap().starts_with(r#"Error: Data read, but end of buffer not reached {"pid":77,"#));
    // `{ a: <ext> }` as a map: an unknown type and a fixext 1 throw.
    let map = |v: &[u8]| [&[0x81, 0xa1, b'a'][..], v].concat();
    assert_eq!(err(&map(&[0xd5, 0x01, 0, 0])).as_deref(), Some("Error: Unknown extension type 1"));
    assert_eq!(err(&map(&[0xd4, 0x02, 0])).as_deref(), Some("Error: Unknown extension 2"));
    // 0xc1, a Buffer and a record id with no structure.
    assert_eq!(decode::nested(&map(&[0xc1])).unwrap()["a"], serde_json::json!({}));
    assert_eq!(decode::nested(&map(&[0xc4, 1, b'x'])).unwrap()["a"], "x");
    assert_eq!(decode::nested(&map(&[0x4f])).unwrap()["a"], 79);
}

/// msgpackr's built-in extensions read into the values Node holds, and
/// print as its template strings print them.
#[test]
fn the_nested_reader_reads_msgpackrs_extensions() {
    use super::js::Js;
    let map = |v: &[u8]| [&[0x81, 0xa1, b'a'][..], v].concat();
    let a = |v: &[u8]| decode::read_nested(&map(v)).unwrap().get("a").clone();
    assert_eq!(a(&[0xd6, 0xff, 0, 0, 0, 1]), Js::Date(1000.0));
    assert_eq!(a(&[0xd4, 0x00, 0x07]), Js::Undefined);
    assert_eq!(a(&[0xd4, 0x42, 0xff]).to_str(), "-1");
    // A Set, an Error and a RegExp read the value after their data.
    assert_eq!(a(&[0xd4, 0x73, 0, 0x92, 1, 2]), Js::Set(vec![Js::Number(1.0), Js::Number(2.0)]));
    assert_eq!(a(&[0xd4, 0x65, 0, 0x92, 0xa9, b'T', b'y', b'p', b'e', b'E', b'r', b'r', b'o', b'r', 0xa1, b'x']).to_str(), "TypeError: x");
    assert_eq!(a(&[0xd4, 0x78, 0, 0x92, 0xa2, b'a', b'/', 0xa1, b'g']).to_str(), "/a\\//g");
    // A typed array: an Int16Array of 1 and 2.
    assert_eq!(a(&[0xc7, 5, 0x74, 3, 1, 0, 2, 0]).to_str(), "1,2");
    // A structured clone id, then a pointer to it.
    let both = [&[0x82, 0xa1, b'a', 0xd6, 0x69, 0, 0, 0, 1, 0xa1, b'x', 0xa1, b'b', 0xd6, 0x70, 0, 0, 0, 1][..]].concat();
    assert_eq!(decode::read_nested(&both).unwrap().get("b"), &Js::Str("x".into()));
    let err = |v: &[u8]| decode::read_nested(&map(v)).unwrap_err();
    assert_eq!(err(&[0xd6, 0x70, 0, 0, 0, 9]).as_deref(), Some("TypeError: Cannot set properties of undefined (setting 'used')"));
    assert_eq!(err(&[0xd4, 0x74, 99]).as_deref(), Some("Error: Could not find typed array for code 99"));
    // A string bundle: the body's `c1 <n>` strings come from after it.
    let bundled = [&[0xd6, 0x62, 0, 0, 0, 9, 0x92, 0xc1, 0x01, 0xc1, 0xff][..], &[0xa1, b'y', 0xa1, b'x']].concat();
    assert_eq!(decode::read_nested(&bundled).unwrap(), Js::Array(vec![Js::Str("x".into()), Js::Str("y".into())]));
}

/// `heartbeat`'s entry with a recovery and a queue, as Node wrote it
/// (startTime 1796887186784 - 125000 in a scratch home): 5 records, each
/// defined inline.
#[test]
fn the_nested_reader_reads_a_recovery() {
    let stored = unhex("d4724097a3706964ab70726f6a656374526f6f74a9737461727454696d65a6737461747573ad6c617374486561727462656174aa696e6465785374617465ac696e64657853746174654174ce00344134a72f722f70726f6acb427a2768b21da000a87761746368696e67cb427a2768d0b55000d4724195a8696e646578696e67ac70656e64696e6746696c6573ab776174636865724d6f6465a57175657565af776174636865725265636f76657279c200a66e6174697665d4724295a46c697665a763617463687570a7636c65616e7570ab61637469766546696c6573b36f6c646573744c697665456469744167654d7301020001cd05dcd4724397a8676170436f756e74af636f7665726564476170436f756e74b36f75747374616e64696e67476170436f756e74b27465726d696e616c4572726f72436f756e74b47265636f6e63696c696174696f6e4e6565646564a86c6173745363616eaa6578636c7573696f6e7302010100c3d4724492a26964a76f7574636f6d65a27331a8636f6d706c657465d4724594a86174746163686564ac6c69746572616c436f756e74ab66696c746572436f756e74ab66696e6765727072696e74c20304a26162cb427a2768d0b55000");
    let v = decode::nested(&stored).unwrap();
    assert_eq!(v["projectRoot"], "/r/proj");
    let state = &v["indexState"];
    assert_eq!(state["queue"]["oldestLiveEditAgeMs"], 1500);
    assert_eq!(state["watcherRecovery"]["lastScan"], serde_json::json!({"id": "s1", "outcome": "complete"}));
    assert_eq!(state["watcherRecovery"]["exclusions"]["fingerprint"], "ab");
    assert_eq!(state["watcherRecovery"]["reconciliationNeeded"], true);
    assert!(decode::nested(&stored[..stored.len() - 1]).is_none());
}

fn get(store: &WatcherStore, key: &str) -> Option<WatcherInfo> {
    let k = codec::meta_key(key).unwrap();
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

fn raw_keys(store: &WatcherStore) -> Vec<Vec<u8>> {
    store
        .env
        .read(|t| {
            let mut keys = Vec::new();
            t.range(None, |k, _| {
                keys.push(k.to_vec());
                Ok(true)
            })?;
            Ok(keys)
        })
        .unwrap()
}

fn sorted_keys(infos: Vec<WatcherInfo>) -> Vec<String> {
    let mut keys: Vec<String> = infos.into_iter().map(|w| w.key).collect();
    keys.sort();
    keys
}

fn sorted(roots: &[&String]) -> Vec<String> {
    let mut roots: Vec<String> = roots.iter().map(|r| r.to_string()).collect();
    roots.sort();
    roots
}

#[test]
fn long_roots_with_control_characters_round_trip() {
    let dir = temp("long");
    let store = WatcherStore::open_at(&dir.join("watchers.lmdb"), std::process::id() as f64).unwrap();
    let long = format!("/w/{}", "r".repeat(70));
    let roots = [format!("{long}\x00a"), format!("{long}\x02c"), format!("{long}\x04d"), format!("\x01{}", "s".repeat(70))];
    for root in &roots {
        store.register(&reg(root, "watching", None, false, None)).unwrap();
    }
    assert_eq!(sorted_keys(store.list(true).unwrap()), sorted(&roots.iter().collect::<Vec<_>>()));
    store.heartbeat().unwrap();
    for k in raw_keys(&store) {
        assert!(matches!(codec::decode_key(&k), codec::Key::Str(s) if roots.contains(&s)), "{k:?}");
    }
    for root in &roots {
        assert_eq!(get(&store, root).unwrap().key, *root);
        store.unregister_root(root);
    }
    assert!(raw_keys(&store).is_empty());
}

/// Keys an older gmax wrote for long roots, unescaped as lmdb-js writes a
/// long string: 1 and 2 read back as arrays, 4 is dropped. Each entry is
/// read by its `projectRoot`; the heartbeat moves this process's to their
/// escaped keys, and a removal takes the unescaped key with it.
#[test]
fn a_legacy_long_root_is_read_and_its_key_moved_or_removed() {
    let dir = temp("legacy");
    let me = std::process::id() as f64;
    let store = WatcherStore::open_at(&dir.join("watchers.lmdb"), me).unwrap();
    let long = format!("/w/{}", "r".repeat(70));
    let one = format!("{long}\x01b");
    let two = format!("{long}\x02c");
    let four = format!("{long}\x04d");
    let dead = format!("{long}\x01dead");
    for (root, pid) in [(&one, me), (&two, me), (&four, me), (&dead, 999_999_999.0)] {
        let mut fields = store.fields(&reg(root, "watching", None, false, None), now_ms());
        fields[0].1 = JsValue::Number(pid);
        let (_, v) = store.encode(root, &fields).unwrap();
        store.env.write(|t| t.put(&codec::encode_key(root)?, &v)).unwrap();
    }
    assert_eq!(sorted_keys(store.list(true).unwrap()), sorted(&[&one, &two, &four, &dead]));
    assert_eq!(sorted_keys(store.list(false).unwrap()), sorted(&[&one, &two, &four]));
    store.heartbeat().unwrap();
    store.unregister_root(&four);
    let mut want = vec![codec::meta_key(&one).unwrap(), codec::meta_key(&two).unwrap()];
    want.sort();
    assert_eq!(raw_keys(&store), want);
    assert_eq!(get(&store, &one).unwrap().key, one);
    // A 4 before a 0 to 4 could be another root's new key, so that root's
    // unescaped form is left alone.
    let other = format!("{long}\x01x");
    store.register(&reg(&other, "watching", None, false, None)).unwrap();
    store.unregister_root(&format!("{long}\x04\x01x"));
    assert!(get(&store, &other).is_some());
}

/// The Rust side of `check/watch/watchers.mjs`, which runs it with
/// `--ignored`: applies the ops in the JSON file `$GMAXD_WATCHERS_OPS` names
/// to the store there, as its pid, and writes each list's roots to its `out`.
#[test]
#[ignore]
fn watchers_differential() {
    let Some(file) = std::env::var_os("GMAXD_WATCHERS_OPS") else { return };
    let spec: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let path = Path::new(spec["store"].as_str().unwrap());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let store = WatcherStore::open_at(path, spec["pid"].as_f64().unwrap()).unwrap();
    let mut lists = Vec::new();
    let mut standalone = None;
    for op in spec["ops"].as_array().unwrap() {
        let root = op["root"].as_str().unwrap_or_default();
        match op["op"].as_str().unwrap() {
            "register" => store.register(&reg(root, "watching", None, false, None)).unwrap(),
            "list" => lists.push(serde_json::json!(store.list(op["stale"].as_bool().unwrap()).unwrap().into_iter().map(|w| w.key).collect::<Vec<_>>())),
            // A per-project watcher's entry with `heartbeat`'s nested
            // `indexState`, and each entry's `indexState` as read back.
            "standalone" => {
                use super::standalone::Entry;
                let mut e = Entry::new(spec["pid"].as_f64().unwrap(), root, 1.0, "watching");
                store.register_standalone(&mut e).unwrap();
                standalone = Some(e);
            }
            "nestedHeartbeat" => {
                use super::standalone::{Health, index_state};
                let e = standalone.as_mut().unwrap();
                let recovery = crate::walk::watch::recovery::WatcherRecoveryState {
                    gap_count: 2,
                    terminal_error_count: 0,
                    covered_gap_count: 1,
                    outstanding_gap_count: 1,
                    reconciliation_needed: true,
                    last_gap_at: Some(5),
                    last_terminal_error_at: None,
                    scan_count: 1,
                    last_scan: Some(crate::walk::watch::recovery::WatcherScan {
                        id: 1,
                        started_at: 6,
                        gap_count_at_start: 1,
                        terminal_error_count_at_start: 0,
                        outcome: ScanOutcome::Complete,
                        finished_at: Some(7),
                    }),
                    last_complete_scan: None,
                    last_attempt_failure: None,
                    exclusions: None,
                };
                let health = Health {
                    indexing: true,
                    pending_files: 3,
                    queue: crate::walk::watch::queue::QueueState { live: 1, active_files: 1, oldest_live_edit_age_ms: Some(1500), ..Default::default() },
                    failed_files: 0,
                    degraded: false,
                    watcher_mode: Some("native"),
                    watcher_reason: Some("r\u{1}".into()),
                    catchup_running: false,
                    recovery,
                };
                store.heartbeat_standalone(e, index_state(&health)).unwrap();
            }
            "states" => lists.push(Value::Array(
                store.list(true).unwrap().into_iter().map(|w| w.nested.map_or(Value::Null, |v| v.get("indexState").to_json())).collect(),
            )),
            // Each entry's `keys` as Node's template strings print them,
            // msgpackr's extension values included.
            "printed" => lists.push(Value::Array(
                store
                    .list(true)
                    .unwrap()
                    .into_iter()
                    .map(|w| {
                        let v = w.value();
                        op["keys"].as_array().unwrap().iter().map(|k| Value::String(v.get(k.as_str().unwrap()).to_str())).collect()
                    })
                    .collect(),
            )),
            "heartbeat" => store.heartbeat().unwrap(),
            "unregisterRoot" => store.unregister_root(root),
            other => panic!("unknown op {other}"),
        }
    }
    std::fs::write(spec["out"].as_str().unwrap(), serde_json::to_vec(&lists).unwrap()).unwrap();
}
