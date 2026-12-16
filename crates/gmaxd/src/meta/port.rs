//! The indexing path's `MetaStore` (`src/index/meta_port.rs`) on the LMDB
//! cache.
//!
//! The port's `MetaEntry` is a struct, so it holds no field order and no
//! undefined fields. Its fields are written in the order Node's writers give
//! them: `hash, mtimeMs, size, hashVersion, hasVectors, generation`, then
//! `docStatusRefresh`, each only when set. That is the order of every entry
//! in the 42,460-entry copy, of the batch processor's and syncer's literals,
//! and of the spreads (`{ ...cached, mtimeMs }`, `{ ...entry,
//! docStatusRefresh }`) applied to them. An old entry with `hasVectors` but no
//! `hashVersion` would be stamped in this order, where Node appends
//! `hashVersion` after `hasVectors`; no such entry was found.
//!
//! The trait's methods cannot fail, so a read that fails is reported on
//! stderr and reads as no entry (the file is then reprocessed, which writes
//! its entry again), and a write that fails panics rather than leave the
//! cache behind the rows.

use super::codec::JsValue;
use super::entry::{DOC_STATUS_REFRESH, GENERATION, HAS_VECTORS, HASH_VERSION, MetaEntry};
use super::MetaCache;
use crate::index::meta_port::{self as port, DocStatusRefresh, MetaStore};

pub fn to_port(e: &MetaEntry) -> port::MetaEntry {
    port::MetaEntry {
        hash: e.hash().unwrap_or_default().to_string(),
        mtime_ms: e.mtime_ms().unwrap_or(f64::NAN),
        size: e.size().map(|s| s as u64).unwrap_or(0),
        hash_version: e.hash_version().map(|v| v as u32),
        has_vectors: e.has_vectors(),
        doc_status_refresh: match e.doc_status_refresh() {
            Some("pending") => Some(DocStatusRefresh::Pending),
            Some("indexed") => Some(DocStatusRefresh::Indexed),
            _ => None,
        },
        generation: e.generation().map(str::to_string),
    }
}

pub fn from_port(p: &port::MetaEntry) -> MetaEntry {
    let mut e = MetaEntry::default();
    e.set("hash", JsValue::Str(p.hash.clone()));
    e.set("mtimeMs", JsValue::Number(p.mtime_ms));
    e.set("size", JsValue::Number(p.size as f64));
    if let Some(v) = p.hash_version {
        e.set(HASH_VERSION, JsValue::Number(v as f64));
    }
    if let Some(v) = p.has_vectors {
        e.set(HAS_VECTORS, JsValue::Bool(v));
    }
    if let Some(g) = &p.generation {
        e.set(GENERATION, JsValue::Str(g.clone()));
    }
    if let Some(d) = p.doc_status_refresh {
        let s = match d {
            DocStatusRefresh::Pending => "pending",
            DocStatusRefresh::Indexed => "indexed",
        };
        e.set(DOC_STATUS_REFRESH, JsValue::Str(s.into()));
    }
    e
}

fn write_batch(cache: &MetaCache, puts: &[(String, port::MetaEntry, bool)], deletes: &[String]) -> anyhow::Result<()> {
    let puts: Vec<_> = puts.iter().map(|(path, entry, rows_updated)| (path.clone(), from_port(entry), *rows_updated)).collect();
    cache.write(&puts, deletes)
}

impl MetaStore for MetaCache {
    fn lmdb(&self) -> Option<&MetaCache> {
        Some(self)
    }

    fn get(&self, path: &str) -> Option<port::MetaEntry> {
        match MetaCache::get(self, path) {
            Ok(e) => e.as_ref().map(to_port),
            Err(err) => {
                eprintln!("gmaxd: MetaCache read of {path} failed: {err:#}");
                None
            }
        }
    }

    fn put(&mut self, path: &str, entry: port::MetaEntry, rows_updated: bool) {
        if let Err(err) = MetaCache::put(self, path, &from_port(&entry), rows_updated) {
            panic!("MetaCache write of {path} failed: {err:#}");
        }
    }

    fn delete(&mut self, path: &str) {
        if let Err(err) = MetaCache::delete(self, path) {
            panic!("MetaCache delete of {path} failed: {err:#}");
        }
    }

    fn write_batch(&mut self, puts: &[(String, port::MetaEntry, bool)], deletes: &[String]) -> anyhow::Result<()> {
        write_batch(self, puts, deletes)
    }

    fn delete_prefix(&mut self, prefix: &str) {
        if let Err(err) = MetaCache::delete_prefix(self, prefix) {
            panic!("MetaCache delete of {prefix}* failed: {err:#}");
        }
    }

    fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        match MetaCache::keys_with_prefix(self, prefix) {
            Ok(keys) => keys.into_iter().collect(),
            Err(err) => {
                eprintln!("gmaxd: MetaCache key listing of {prefix} failed: {err:#}");
                Vec::new()
            }
        }
    }
}

/// The daemon's 1 handle, shared by every project's processor: LMDB allows
/// 1 environment per file per process, and each write is its own
/// transaction, so the processors' writes serialize on LMDB's writer lock.
impl MetaStore for std::sync::Arc<MetaCache> {
    fn lmdb(&self) -> Option<&MetaCache> {
        Some(self)
    }

    fn get(&self, path: &str) -> Option<port::MetaEntry> {
        MetaStore::get(self.as_ref(), path)
    }

    fn put(&mut self, path: &str, entry: port::MetaEntry, rows_updated: bool) {
        if let Err(err) = MetaCache::put(self, path, &from_port(&entry), rows_updated) {
            panic!("MetaCache write of {path} failed: {err:#}");
        }
    }

    fn delete(&mut self, path: &str) {
        if let Err(err) = MetaCache::delete(self, path) {
            panic!("MetaCache delete of {path} failed: {err:#}");
        }
    }

    fn write_batch(&mut self, puts: &[(String, port::MetaEntry, bool)], deletes: &[String]) -> anyhow::Result<()> {
        write_batch(self.as_ref(), puts, deletes)
    }

    fn delete_prefix(&mut self, prefix: &str) {
        if let Err(err) = MetaCache::delete_prefix(self, prefix) {
            panic!("MetaCache delete of {prefix}* failed: {err:#}");
        }
    }

    fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        MetaStore::keys_with_prefix(self.as_ref(), prefix)
    }
}
