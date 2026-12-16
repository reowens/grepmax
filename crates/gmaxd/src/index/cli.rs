//! `gmaxd index --root <dir> --store <dir> --meta <meta.lmdb> --models <dir>
//! --ort-lib <lib> [--reset 1] [--generation-mark <mark>] [--meta-out <jsonl>]`:
//! a one-shot full index of a root into a store, then exit. With no
//! `--generation-mark`, the mark is the configured generation's of
//! `GMAX_HOME` (else `~/.gmax`), as `initialSync` computes it. The store is held
//! under a shared store lease for the whole run, as `VectorDB.getLease` holds
//! it; the MetaCache is the LMDB cache at `--meta`, written as Node's
//! `MetaCache` writes it. Node's default path is `cache/meta.lmdb` under
//! `GMAX_HOME`; here it is always given, so no run falls back to the shared
//! `~/.gmax`. Prints the sync result as 1 JSON line; with `--meta-out`, every
//! MetaCache entry left, 1 JSON line each in key order.

use super::meta_port::{DocStatusRefresh, MetaStore};
use super::sync::{SyncOptions, initial_sync};
use super::worker::EmbedWorker;
use crate::embed::Embedder;
use crate::generation::project::ProjectGeneration;
use crate::lease::{Options, StoreLease};
use crate::meta::MetaCache;
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

const USAGE: &str = "usage: gmaxd index --root <dir> --store <dir> --meta <meta.lmdb> --models <dir> --ort-lib <lib> [--reset 1] [--generation-mark <mark>] [--meta-out <jsonl>]";

/// Opens the LMDB MetaCache for writing; one that opens read-only (the
/// containment or disk check refused) is an error here, since the indexing
/// path cannot record what it writes.
pub fn open_meta(path: &str) -> Result<MetaCache> {
    let meta = MetaCache::open(Path::new(&crate::walk::node_path::resolve(path)), false)?;
    if meta.is_read_only() {
        return Err(anyhow!("MetaCache {path} opened read-only; store writes are refused"));
    }
    Ok(meta)
}

pub fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
    let need = |k: &str| get(k).ok_or_else(|| anyhow!("--{k} is required\n{USAGE}"));
    let root = need("root")?;
    let store = crate::walk::node_path::resolve(&need("store")?);
    crate::storage::lance(&store)?;
    let models = need("models")?;
    let ort_lib = need("ort-lib")?;
    let meta_path = need("meta")?;
    let mark = match get("generation-mark") {
        Some(mark) => mark,
        None => crate::generation::configured_mark(&crate::generation::default_home())?,
    };
    let options = SyncOptions {
        project_root: root,
        reset: get("reset").is_some_and(|v| v != "0"),
        generation: ProjectGeneration::for_mark(Some(&mark)),
        generation_mark: Some(mark),
        ..Default::default()
    };
    std::fs::create_dir_all(&store)?;
    let mut lease = StoreLease::acquire_shared(Options::new(&store).role("gmaxd index"))?;
    let outcome = (|| {
        let mut meta = open_meta(&meta_path)?;
        let worker = EmbedWorker { embedder: Arc::new(Embedder::new(Path::new(&models), Path::new(&ort_lib))?) };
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
        for key in MetaStore::keys_with_prefix(&meta, "") {
            let Some(e) = MetaStore::get(&meta, &key) else { continue };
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
