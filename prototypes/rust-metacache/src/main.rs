//! Reads a copy of gmax's MetaCache (meta.lmdb) and writes every entry as one
//! canonical JSON line, so node/compare.mjs can check it field by field
//! against what the `lmdb` npm package reads from the same file.
//!
//!   gmax-rust-metacache <meta.lmdb> <out.jsonl> [--lock]
//!
//! Without --lock the environment opens with MDB_NOLOCK, which is right for a
//! quiescent copy. --lock takes a reader slot in `<file>-lock` like a live
//! reader would (and creates that file if it is missing).

mod codec;
mod lmdb;

use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::{Value as Json, json};

use codec::{Key, Value, decode_key, decode_value, decompress};

const DICT: &[u8] = include_bytes!(env!("GMAX_LMDB_JS_DICT"));

fn canon(v: &Value) -> Json {
    match v {
        Value::Nil => json!({ "nil": true }),
        Value::Bool(b) => json!({ "bool": b }),
        Value::Str(s) => json!({ "str": s }),
        Value::Bin(b) => json!({ "bin": hex(b) }),
        Value::Array(a) => json!({ "array": a.iter().map(canon).collect::<Vec<_>>() }),
        Value::Map(m) => json!({
            "map": m.iter().map(|(k, v)| json!([k, canon(v)])).collect::<Vec<_>>()
        }),
        n => json!({
            "num": format!("{:016x}", n.as_f64().unwrap().to_bits()),
            "wire": n.wire_type(),
        }),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        bail!("usage: gmax-rust-metacache <meta.lmdb> <out.jsonl> [--lock]");
    }
    let path = PathBuf::from(&args[0]);
    let lock = args.iter().any(|a| a == "--lock");
    let mut out = BufWriter::new(std::fs::File::create(&args[1]).context("create output")?);

    let started = Instant::now();
    let env = lmdb::Env::open_read_only(&path, !lock)?;
    let mut entries = 0u64;
    let mut compressed = 0u64;
    let mut failures = Vec::new();
    let mut shapes: BTreeMap<String, u64> = BTreeMap::new();
    let mut wire: BTreeMap<String, u64> = BTreeMap::new();
    let mut key_kinds: BTreeMap<&str, u64> = BTreeMap::new();
    let stat = env.for_each(|k, stored| {
        entries += 1;
        let key = decode_key(k);
        *key_kinds
            .entry(match key {
                Key::Str(_) => "string",
                Key::Parts(_) => "array",
                Key::Other(_) => "other",
            })
            .or_default() += 1;
        let inflated = decompress(stored, DICT)?;
        if inflated.is_some() {
            compressed += 1;
        }
        let bytes = inflated.as_deref().unwrap_or(stored);
        let value = match decode_value(bytes) {
            Ok(v) => v,
            Err(e) => {
                failures.push(json!({ "keyHex": hex(k), "error": e.to_string() }));
                return Ok(());
            }
        };
        match &value {
            Value::Map(m) => {
                let names: Vec<&str> = m.iter().map(|(n, _)| n.as_str()).collect();
                *shapes.entry(names.join(",")).or_default() += 1;
                for (n, v) in m {
                    *wire.entry(format!("{n}:{}", v.wire_type())).or_default() += 1;
                }
            }
            other => *shapes.entry(format!("<{}>", other.wire_type())).or_default() += 1,
        }
        let key_json = match &key {
            Key::Str(s) => json!(s),
            Key::Parts(p) => json!(p),
            Key::Other(b) => json!({ "otherHex": hex(b) }),
        };
        let line = json!({ "keyHex": hex(k), "key": key_json, "value": canon(&value) });
        serde_json::to_writer(&mut out, &line)?;
        out.write_all(b"\n")?;
        Ok(())
    })?;
    out.flush()?;
    let summary = json!({
        "path": path,
        "entries": entries,
        "statEntries": stat.ms_entries,
        "pageSize": stat.ms_psize,
        "depth": stat.ms_depth,
        "leafPages": stat.ms_leaf_pages,
        "overflowPages": stat.ms_overflow_pages,
        "compressedValues": compressed,
        "decodeFailures": failures,
        "keyKinds": key_kinds,
        "shapes": shapes,
        "fieldWireTypes": wire,
        "ms": started.elapsed().as_secs_f64() * 1000.0,
    });
    println!("{}", serde_json::to_string_pretty(&summary)?);
    if !summary["decodeFailures"].as_array().unwrap().is_empty() {
        std::process::exit(1);
    }
    Ok(())
}
