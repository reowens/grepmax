//! `gmaxd replay`: apply a list of file states to a store copy as the batch
//! processor writes a live file (`ProjectBatchProcessor`'s per-file path in
//! `batch-processor.ts`, with `WorkerOrchestrator.processFile` for the rows),
//! and print 1 JSON line per state with its counts and the table version.
//!
//! Each state is `{"path", "bytes"}` (base64), the file's whole content at
//! that point. The MetaCache entry the batch processor reads is held in
//! memory (hash, size, whether the file has vectors); nothing is read from
//! disk. `--id-index` runs the index owner's check after every state
//! (`ensurePathIndex`, then `ensureIdIndex`), which Node runs in the
//! background after a write.

use super::rows::{apply_reused_embeddings, keep_stored_rows, prepare_records, write_rows, RowWrite};
use super::table::WriteTable;
use crate::embed::{Embedder, embed_rows};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::Path;

struct Meta {
    hash: String,
    size: usize,
    has_vectors: bool,
}

fn b64_decode(s: &str) -> Result<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut map = [255u8; 256];
    for (i, &c) in T.iter().enumerate() {
        map[c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in s.as_bytes() {
        if c == b'=' {
            break;
        }
        let v = map[c as usize];
        if v == 255 {
            return Err(anyhow!("bad base64 byte {c}"));
        }
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

async fn table_version(db: &WriteTable) -> Result<Option<u64>> {
    match db.db.open_table(super::table::TABLE_NAME).execute().await {
        Ok(t) => Ok(Some(t.version().await?)),
        Err(lancedb::Error::TableNotFound { .. }) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// 1 state through the batch processor's live path. Answers the line to print.
async fn apply_state(
    db: &WriteTable,
    embedder: &Embedder,
    meta: &mut HashMap<String, Meta>,
    path: &str,
    bytes: &[u8],
) -> Result<Value> {
    let hash = crate::chunk::sha256_hex(bytes);
    let cached = meta.get(path);
    if let Some(c) = cached {
        if c.size == bytes.len() && c.hash == hash {
            return Ok(json!({"outcome": "unchanged"}));
        }
    }
    // `loadStoredRows`: an optimisation only, a failed read costs a rewrite.
    let stored = match cached {
        Some(c) if c.has_vectors => match db.get_stored_rows(path).await {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("[replay] stored row lookup failed for {path}: {e:#}");
                None
            }
        },
        _ => None,
    };
    let deletes = vec![path.to_string()];
    // processFile: the size and extension check, the empty, binary and
    // generated skips (shouldDelete), then chunking.
    let f = if crate::walk::patterns::is_indexable_file(path, bytes.len() as u64) && !crate::walk::patterns::is_pdf(path) {
        crate::chunk::prepare_file(path, bytes)
    } else {
        crate::chunk::FileRows { hash: hash.clone(), skipped: Some("non-indexable"), rows: Vec::new() }
    };
    if let Some(why) = f.skipped {
        write_rows(db, RowWrite::default(), &deletes).await?;
        meta.insert(path.to_string(), Meta { hash, size: bytes.len(), has_vectors: false });
        return Ok(json!({"outcome": "delete", "reason": why}));
    }
    let chunks = f.rows.len();
    let keys: Option<HashSet<String>> =
        stored.as_ref().filter(|s| !s.embeddings.is_empty()).map(|s| s.embeddings.keys().cloned().collect());
    let embedded = embed_rows(embedder, &f.rows, keys.as_ref())?;
    let mut records = prepare_records(path, &hash, f.rows);
    for (r, e) in records.iter_mut().zip(embedded.embeddings) {
        if let Some(e) = e {
            r.embedding = e.into();
        }
    }
    apply_reused_embeddings(&mut records, &embedded.reused, stored.as_ref().map(|s| &s.embeddings))?;
    let reused: Vec<usize> = embedded.reused.iter().map(|(i, _)| *i).collect();
    let rows = keep_stored_rows(records, &reused, stored.as_ref().map(|s| s.rows.as_slice()));
    let (kept, moved, written) = (rows.kept_ids.len(), rows.patches.len(), rows.records.len());
    let outcome = write_rows(db, rows, &deletes).await?;
    meta.insert(path.to_string(), Meta { hash, size: bytes.len(), has_vectors: chunks > 0 });
    Ok(json!({
        "outcome": "write",
        "chunks": chunks,
        "reused": embedded.reused.len(),
        "kept": kept + moved,
        "moved": moved,
        "written": written,
        "patched": outcome.patched,
        "inserted": outcome.inserted,
    }))
}

/// `gmaxd replay --store <dir> --states <jsonl> --models <dir> --ort-lib <lib> [--id-index 1]`.
pub fn run(args: &[(String, String)]) -> Result<()> {
    const USAGE: &str =
        "usage: gmaxd replay --store <dir> --states <jsonl> --models <dir> --ort-lib <lib> [--id-index 1]";
    let get = |k: &str| {
        args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{k} is required\n{USAGE}"))
    };
    let store = get("store")?;
    crate::storage::lance(&store)?;
    let states = get("states")?;
    let id_index = args.iter().any(|(k, v)| k == "id-index" && v != "0");
    let embedder = Embedder::new(Path::new(&get("models")?), Path::new(&get("ort-lib")?))?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(async {
        let db = WriteTable::connect(&store).await?;
        let mut meta = HashMap::new();
        let mut out = std::io::stdout().lock();
        let reader = std::io::BufReader::new(std::fs::File::open(&states).with_context(|| states.clone())?);
        for (n, line) in reader.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let state: Value = serde_json::from_str(&line)?;
            let path = state["path"].as_str().ok_or_else(|| anyhow!("state {n} has no path"))?;
            let bytes = b64_decode(state["bytes"].as_str().unwrap_or(""))?;
            let started = std::time::Instant::now();
            let mut result = apply_state(&db, &embedder, &mut meta, path, &bytes).await?;
            let index = if id_index {
                Some(vec![db.ensure_scalar_index("path", "path_idx").await?, db.ensure_scalar_index("id", "id_idx").await?])
            } else {
                None
            };
            let obj = result.as_object_mut().unwrap();
            obj.insert("step".into(), json!(state.get("step").cloned().unwrap_or(json!(n))));
            obj.insert("path".into(), json!(path));
            obj.insert("index".into(), json!(index));
            obj.insert("version".into(), json!(table_version(&db).await?));
            obj.insert("ms".into(), json!(started.elapsed().as_millis() as u64));
            writeln!(out, "{result}")?;
            out.flush()?;
        }
        Ok::<_, anyhow::Error>(())
    })?;
    eprintln!("[gmaxd replay] {}", crate::process_usage());
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64() {
        assert_eq!(super::b64_decode("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(super::b64_decode("").unwrap(), b"");
        assert_eq!(super::b64_decode("AP8=").unwrap(), vec![0, 255]);
    }
}
