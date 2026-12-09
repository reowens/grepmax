//! `gmaxd index --root <dir> --store <dir> --models <dir> --ort-lib <lib>
//! [--reset 1] [--generation-mark <mark>] [--meta-out <jsonl>]`: a one-shot
//! full index of a root into a store, then exit. The store is held under a
//! shared store lease for the whole run, as `VectorDB.getLease` holds it; the
//! MetaCache is in memory. Prints the sync result as 1 JSON line; with
//! `--meta-out`, every MetaCache entry left, 1 JSON line each in key order.

use super::meta_port::{DocStatusRefresh, MemoryMeta, MetaStore};
use super::sync::{SyncOptions, initial_sync};
use super::worker::EmbedWorker;
use crate::embed::Embedder;
use crate::lease::{Options, StoreLease};
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow};
use serde_json::json;
use std::io::Write;
use std::path::Path;

const USAGE: &str = "usage: gmaxd index --root <dir> --store <dir> --models <dir> --ort-lib <lib> [--reset 1] [--generation-mark <mark>] [--meta-out <jsonl>]";

pub fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
    let need = |k: &str| get(k).ok_or_else(|| anyhow!("--{k} is required\n{USAGE}"));
    let root = need("root")?;
    let store = crate::walk::node_path::resolve(&need("store")?);
    let models = need("models")?;
    let ort_lib = need("ort-lib")?;
    let options = SyncOptions {
        project_root: root,
        reset: get("reset").is_some_and(|v| v != "0"),
        generation_mark: get("generation-mark"),
    };
    std::fs::create_dir_all(&store)?;
    let mut lease = StoreLease::acquire_shared(Options::new(&store).role("gmaxd index"))?;
    let outcome = (|| {
        let worker = EmbedWorker { embedder: Embedder::new(Path::new(&models), Path::new(&ort_lib))? };
        let mut meta = MemoryMeta::new();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
        let result = rt.block_on(async {
            let db = WriteTable::connect(&store).await?;
            initial_sync(&db, &mut meta, &worker, &options).await
        })?;
        Ok::<_, anyhow::Error>((result, meta))
    })();
    let released = lease.release();
    let (result, meta) = outcome?;
    released?;
    println!("{}", result.to_json());
    if let Some(out) = get("meta-out") {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&out)?);
        for key in meta.keys_with_prefix("") {
            let e = meta.get(&key).unwrap();
            let refresh = e.doc_status_refresh.map(|r| match r {
                DocStatusRefresh::Pending => "pending",
                DocStatusRefresh::Indexed => "indexed",
            });
            writeln!(
                f,
                "{}",
                json!({
                    "path": key,
                    "hash": e.hash,
                    "mtimeMs": e.mtime_ms,
                    "size": e.size,
                    "hashVersion": e.hash_version,
                    "hasVectors": e.has_vectors,
                    "docStatusRefresh": refresh,
                    "generation": e.generation,
                })
            )?;
        }
    }
    eprintln!("[gmaxd index] {}", crate::process_usage());
    Ok(())
}
