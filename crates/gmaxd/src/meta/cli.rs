//! `gmaxd meta`: the checks' Rust side, beside `check/meta/node-meta.ts`.
//!
//!   gmaxd meta dump <meta.lmdb> <out.jsonl>     every key and stored value as hex, with the decoded value
//!   gmaxd meta reencode <meta.lmdb> <out.json>  decodes and re-encodes every key and value, byte for byte
//!   gmaxd meta copy <from.lmdb> <to.lmdb>       writes every entry of one cache into another through `write`
//!   gmaxd meta apply <meta.lmdb> <ops.jsonl>    applies put, delete, deletePrefix and commitDocStatusRefresh ops
//!   gmaxd meta watch <meta.lmdb> <paths.json> <ready> <go> <out.jsonl>
//!                                               reads paths, signals ready, waits for go, reads them again
//!   gmaxd meta reconcile <cases.jsonl>          the coherence rules for each case, 1 JSON line each
//!
//! A decoded value is printed as `[[name, {"t": type, "v": value}], ...]`,
//! numbers as the hex of their float64 bits; `check/meta/node-meta.ts` prints
//! the same form from what Node's MetaCache reads.

use std::io::{BufRead, BufWriter, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::codec::{self, Decoded, JsValue, Key};
use super::coherence::{Reconciliation, is_meta_entry_cache_current, reconcile_meta_entry};
use super::{MetaCache, MetaEntry, port};

const USAGE: &str = "usage: gmaxd meta dump|reencode|copy|apply|watch|reconcile ... (see src/meta/cli.rs)";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn canon_value(v: &JsValue) -> Value {
    match v {
        JsValue::Undefined => json!({"t": "undefined"}),
        JsValue::Null => json!({"t": "null"}),
        JsValue::Bool(b) => json!({"t": "bool", "v": b}),
        JsValue::Number(n) => json!({"t": "number", "v": format!("{:016x}", n.to_bits())}),
        JsValue::Str(s) => json!({"t": "str", "v": s}),
    }
}

pub fn canon_fields(fields: &[(String, JsValue)]) -> Value {
    Value::Array(fields.iter().map(|(n, v)| json!([n, canon_value(v)])).collect())
}

fn canon_decoded(d: &Decoded) -> Value {
    match d {
        Decoded::Object(f) => json!({"object": canon_fields(f)}),
        Decoded::Scalar(v) => json!({"scalar": canon_value(v)}),
    }
}

fn canon_key(k: &Key) -> Value {
    match k {
        Key::Str(s) => json!(s),
        Key::Parts(p) => json!(p),
        Key::Other(b) => json!({"otherHex": hex(b)}),
    }
}

/// An op's value: JSON scalars, with `{"undefined": true}` for undefined.
fn js_value(v: &Value) -> Result<JsValue> {
    Ok(match v {
        Value::Null => JsValue::Null,
        Value::Bool(b) => JsValue::Bool(*b),
        Value::Number(n) => JsValue::Number(n.as_f64().ok_or_else(|| anyhow!("number {n}"))?),
        Value::String(s) => JsValue::Str(s.clone()),
        Value::Object(o) if o.get("undefined") == Some(&Value::Bool(true)) => JsValue::Undefined,
        other => bail!("unsupported field value {other}"),
    })
}

/// An entry as `[[name, value], ...]` in field order.
fn entry_from(v: &Value) -> Result<MetaEntry> {
    let pairs = v.as_array().ok_or_else(|| anyhow!("entry must be [[name, value], ...]"))?;
    let mut fields = Vec::with_capacity(pairs.len());
    for p in pairs {
        let name = p.get(0).and_then(Value::as_str).ok_or_else(|| anyhow!("field name in {p}"))?;
        fields.push((name.to_string(), js_value(p.get(1).unwrap_or(&Value::Null))?));
    }
    Ok(MetaEntry::from_fields(fields))
}

fn str_arg<'a>(op: &'a Value, k: &str) -> Result<&'a str> {
    op.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("op needs {k}: {op}"))
}

pub fn run(args: &[String]) -> Result<()> {
    let a = |i: usize| args.get(i).map(String::as_str).ok_or_else(|| anyhow!("{USAGE}"));
    match a(0)? {
        "dump" => dump(Path::new(a(1)?), Path::new(a(2)?)),
        "reencode" => reencode(Path::new(a(1)?), Path::new(a(2)?)),
        "copy" => copy(Path::new(a(1)?), Path::new(a(2)?)),
        "apply" => apply(Path::new(a(1)?), Path::new(a(2)?)),
        "watch" => watch(Path::new(a(1)?), Path::new(a(2)?), Path::new(a(3)?), Path::new(a(4)?), Path::new(a(5)?)),
        "reconcile" => reconcile(Path::new(a(1)?)),
        _ => bail!("{USAGE}"),
    }
}

fn dump(lmdb: &Path, out: &Path) -> Result<()> {
    let cache = MetaCache::open(lmdb, true)?;
    let mut w = BufWriter::new(std::fs::File::create(out).context("create output")?);
    let mut n = 0usize;
    cache.for_each_raw(|k, v| {
        let decoded = match codec::decompress(v, lmdb_js_sys::DICT)? {
            Some(inflated) => codec::decode_value(&inflated),
            None => codec::decode_value(v),
        };
        let decoded = match decoded {
            Ok(d) => canon_decoded(&d),
            Err(e) => json!({"error": e.to_string()}),
        };
        let line = json!({"keyHex": hex(k), "key": canon_key(&codec::decode_key(k)), "valueHex": hex(v), "value": decoded});
        serde_json::to_writer(&mut w, &line)?;
        w.write_all(b"\n")?;
        n += 1;
        Ok(())
    })?;
    w.flush()?;
    println!("{}", json!({"entries": n, "statEntries": cache.entry_count()?}));
    Ok(())
}

/// Every key decoded and written again as ordered-binary, every value decoded
/// and packed again as msgpackr would; each must equal the stored bytes.
fn reencode(lmdb: &Path, out: &Path) -> Result<()> {
    let cache = MetaCache::open(lmdb, true)?;
    let started = Instant::now();
    let (mut entries, mut keys_equal, mut values_equal, mut compressed) = (0usize, 0usize, 0usize, 0usize);
    // The same value through the indexing port's struct and back.
    let (mut port_objects, mut port_equal) = (0usize, 0usize);
    let mut mismatches = Vec::new();
    let mut shapes = std::collections::BTreeMap::<String, usize>::new();
    cache.for_each_raw(|k, v| {
        entries += 1;
        let rekey = match codec::decode_key(k) {
            Key::Str(s) => codec::encode_key(&s).ok(),
            Key::Parts(p) => codec::encode_key_parts(&p.iter().map(String::as_str).collect::<Vec<_>>()).ok(),
            Key::Other(_) => None,
        };
        if rekey.as_deref() == Some(k) {
            keys_equal += 1;
        } else if mismatches.len() < 50 {
            mismatches.push(json!({"keyHex": hex(k), "what": "key", "got": rekey.map(|b| hex(&b))}));
        }
        if codec::decompress(v, lmdb_js_sys::DICT)?.is_some() {
            compressed += 1;
            return Ok(());
        }
        let re = match codec::decode_value(v) {
            Ok(Decoded::Object(f)) => {
                *shapes.entry(f.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(",")).or_default() += 1;
                port_objects += 1;
                let through = port::from_port(&port::to_port(&MetaEntry::from_fields(f.clone())));
                if codec::encode_record(through.fields()) == v {
                    port_equal += 1;
                }
                Ok(codec::encode_record(&f))
            }
            Ok(Decoded::Scalar(s)) => {
                *shapes.entry("<scalar>".into()).or_default() += 1;
                Ok(codec::encode_scalar(&s))
            }
            Err(e) => Err(e.to_string()),
        };
        match re {
            Ok(b) if b == v => values_equal += 1,
            other => {
                if mismatches.len() < 50 {
                    mismatches.push(json!({"keyHex": hex(k), "what": "value", "stored": hex(v),
                        "got": other.as_ref().map(|b| hex(b)).unwrap_or_else(|e| e.clone())}));
                }
            }
        }
        Ok(())
    })?;
    let summary = json!({
        "path": lmdb, "entries": entries, "keysEqual": keys_equal, "valuesEqual": values_equal,
        "compressedSkipped": compressed, "portObjects": port_objects, "portEqual": port_equal, "shapes": shapes, "mismatches": mismatches,
        "ms": started.elapsed().as_secs_f64() * 1000.0,
    });
    std::fs::write(out, serde_json::to_string_pretty(&summary)?)?;
    println!("{}", json!({"entries": entries, "keysEqual": keys_equal, "valuesEqual": values_equal,
        "compressedSkipped": compressed, "portObjects": port_objects, "portEqual": port_equal}));
    if keys_equal != entries || values_equal + compressed != entries || port_equal != port_objects {
        bail!("re-encoding differs; see {}", out.display());
    }
    Ok(())
}

/// Reads every string-keyed entry of `from` and writes it into `to` through
/// `MetaCache::write`, 1,000 puts a transaction (with `rowsUpdated` false, so
/// a stored `docStatusRefresh` is written as it was read), then sets each
/// refresh marker found with `commitDocStatusRefresh` and no files.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let src = MetaCache::open(from, true)?;
    let mut puts = Vec::new();
    let mut markers = Vec::new();
    src.for_each_raw(|k, v| {
        match codec::decode_key(k) {
            Key::Str(s) => match codec::decode_value(v)? {
                Decoded::Object(f) => puts.push((s, MetaEntry::from_fields(f), false)),
                Decoded::Scalar(_) => bail!("scalar value under a path key {s}"),
            },
            Key::Parts(p) if p.len() == 2 && p[0] == "markdown-status-refresh-v1" => markers.push(p[1].clone()),
            other => bail!("unexpected key {other:?}"),
        }
        Ok(())
    })?;
    drop(src);
    let started = Instant::now();
    let dst = MetaCache::open(to, false)?;
    for chunk in puts.chunks(1000) {
        dst.write(chunk, &[])?;
    }
    for root in &markers {
        dst.commit_doc_status_refresh(root, &[])?;
    }
    println!("{}", json!({"puts": puts.len(), "markers": markers.len(), "entries": dst.entry_count()?,
        "ms": started.elapsed().as_secs_f64() * 1000.0}));
    Ok(())
}

/// One op a line, each its own transaction:
/// `{"op":"put","path":p,"entry":[[name,value],...],"rowsUpdated":bool}`,
/// `{"op":"delete","path":p}`, `{"op":"deletePrefix","prefix":p}`,
/// `{"op":"commitDocStatusRefresh","root":r,"files":[[path,hash],...]}`,
/// `{"op":"batch","puts":[[p,entry,rowsUpdated],...],"deletes":[p,...]}`.
fn apply(lmdb: &Path, ops: &Path) -> Result<()> {
    let cache = MetaCache::open(lmdb, false)?;
    let reader = std::io::BufReader::new(std::fs::File::open(ops)?);
    let mut n = 0usize;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let op: Value = serde_json::from_str(&line)?;
        match str_arg(&op, "op")? {
            "put" => cache.put(
                str_arg(&op, "path")?,
                &entry_from(&op["entry"])?,
                op.get("rowsUpdated").and_then(Value::as_bool).unwrap_or(false),
            )?,
            "delete" => cache.delete(str_arg(&op, "path")?)?,
            "deletePrefix" => {
                cache.delete_prefix(str_arg(&op, "prefix")?)?;
            }
            "commitDocStatusRefresh" => {
                let files = op["files"]
                    .as_array()
                    .ok_or_else(|| anyhow!("files"))?
                    .iter()
                    .map(|f| Ok((f[0].as_str().ok_or_else(|| anyhow!("file"))?.to_string(), f[1].as_str().ok_or_else(|| anyhow!("hash"))?.to_string())))
                    .collect::<Result<Vec<_>>>()?;
                cache.commit_doc_status_refresh(str_arg(&op, "root")?, &files)?;
            }
            "batch" => {
                let puts = op["puts"]
                    .as_array()
                    .ok_or_else(|| anyhow!("puts"))?
                    .iter()
                    .map(|p| Ok((p[0].as_str().ok_or_else(|| anyhow!("path"))?.to_string(), entry_from(&p[1])?, p[2].as_bool().unwrap_or(false))))
                    .collect::<Result<Vec<_>>>()?;
                let deletes = op["deletes"]
                    .as_array()
                    .map(|d| d.iter().filter_map(Value::as_str).map(str::to_string).collect::<Vec<_>>())
                    .unwrap_or_default();
                cache.write(&puts, &deletes)?;
            }
            other => bail!("unknown op {other}"),
        }
        n += 1;
    }
    println!("{}", json!({"ops": n, "entries": cache.entry_count()?}));
    Ok(())
}

fn read_paths(cache: &MetaCache, paths: &[String]) -> Result<Vec<Value>> {
    paths
        .iter()
        .map(|p| {
            Ok(json!({"path": p, "raw": cache.raw(p)?.map(|b| hex(&b)),
                "entry": cache.get(p)?.map(|e| canon_fields(e.fields()))}))
        })
        .collect()
}

/// Holds the cache open as the daemon would while another process writes.
fn watch(lmdb: &Path, paths: &Path, ready: &Path, go: &Path, out: &Path) -> Result<()> {
    let paths: Vec<String> = serde_json::from_slice(&std::fs::read(paths)?)?;
    let cache = MetaCache::open(lmdb, false)?;
    let before = read_paths(&cache, &paths)?;
    std::fs::write(ready, b"ready")?;
    let deadline = Instant::now() + Duration::from_secs(120);
    while !go.exists() {
        if Instant::now() > deadline {
            bail!("no go file after 120 s");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let after = read_paths(&cache, &paths)?;
    let mut w = BufWriter::new(std::fs::File::create(out)?);
    for (b, a) in before.iter().zip(&after) {
        serde_json::to_writer(&mut w, &json!({"before": b, "after": a}))?;
        w.write_all(b"\n")?;
    }
    w.flush()?;
    println!("{}", json!({"paths": paths.len(), "entries": cache.entry_count()?}));
    Ok(())
}

/// `{"path", "entry": [[name, value], ...] | null, "vectorPresent", "target"}`
/// a line; prints `reconcileMetaEntry` and `isMetaEntryCacheCurrent` for it.
fn reconcile(cases: &Path) -> Result<()> {
    let reader = std::io::BufReader::new(std::fs::File::open(cases)?);
    let stdout = std::io::stdout();
    let mut w = BufWriter::new(stdout.lock());
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Value = serde_json::from_str(&line)?;
        let path = str_arg(&case, "path")?;
        let entry = match &case["entry"] {
            Value::Null => None,
            v => Some(entry_from(v)?),
        };
        let target = case["target"].as_str();
        let vector_present = case["vectorPresent"].as_bool().unwrap_or(false);
        let result = match reconcile_meta_entry(path, entry.as_ref(), vector_present, target) {
            Reconciliation::Current => json!({"action": "current"}),
            Reconciliation::Stamp(e) => json!({"action": "stamp", "entry": canon_fields(e.fields())}),
            Reconciliation::Reprocess { must_rewrite_vectors } => {
                json!({"action": "reprocess", "mustRewriteVectors": must_rewrite_vectors})
            }
        };
        let current = is_meta_entry_cache_current(entry.as_ref(), path, target);
        serde_json::to_writer(&mut w, &json!({"reconcile": result, "current": current}))?;
        w.write_all(b"\n")?;
    }
    w.flush()?;
    Ok(())
}
