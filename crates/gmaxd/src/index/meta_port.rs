//! The MetaCache as the indexing path reaches it (`src/lib/store/meta-cache.ts`):
//! one entry per file path, read before a file is processed and written after
//! its rows are. [`MetaStore`] is the port; [`MemoryMeta`] keeps the entries
//! in memory, and the LMDB store in `src/meta/` implements the same trait.
//!
//! `put`'s markdown rule (`MetaCache.put`) belongs to the implementation: a
//! markdown entry written with `rows_updated` carries
//! `docStatusRefresh: "indexed"`, one written without keeps the refresh state
//! the stored entry had, and any other file carries none.

use std::collections::BTreeMap;

/// `docStatusRefresh`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocStatusRefresh {
    Pending,
    Indexed,
}

/// `MetaEntry`. Optional fields stay optional: `reconcileMetaEntry` reads an
/// absent `hasVectors` or `hashVersion` differently from a present one.
#[derive(Clone, Debug, PartialEq)]
pub struct MetaEntry {
    pub hash: String,
    pub mtime_ms: f64,
    pub size: u64,
    pub hash_version: Option<u32>,
    pub has_vectors: Option<bool>,
    pub doc_status_refresh: Option<DocStatusRefresh>,
    /// `embeddingGenerationMark` of the rows written for this file.
    pub generation: Option<String>,
}

pub trait MetaStore {
    /// `get(filePath)`.
    fn get(&self, path: &str) -> Option<MetaEntry>;
    /// `put(filePath, entry, rowsUpdated)`.
    fn put(&mut self, path: &str, entry: MetaEntry, rows_updated: bool);
    /// `delete(filePath)`.
    fn delete(&mut self, path: &str);
    /// Publish the metadata for a completed row write together when the
    /// backing store supports a transaction.
    fn write_batch(&mut self, puts: &[(String, MetaEntry, bool)], deletes: &[String]) -> anyhow::Result<()> {
        for (path, entry, rows_updated) in puts {
            self.put(path, entry.clone(), *rows_updated);
        }
        for path in deletes {
            self.delete(path);
        }
        Ok(())
    }
    /// Every entry whose key starts with `prefix` goes.
    fn delete_prefix(&mut self, prefix: &str);
    /// `getKeysWithPrefix(prefix)`, in key order.
    fn keys_with_prefix(&self, prefix: &str) -> Vec<String>;
    /// The LMDB cache behind this store, for what Node runs only when
    /// `metaCache instanceof MetaCache` (the Markdown status refresh).
    fn lmdb(&self) -> Option<&crate::meta::MetaCache> {
        None
    }
}

/// `isMarkdownFile`: `.md` or `.mdx`, any case.
pub fn is_markdown_file(path: &str) -> bool {
    let ext = crate::walk::node_path::extname(path).to_ascii_lowercase();
    ext == ".md" || ext == ".mdx"
}

/// The refresh state `MetaCache.put` stores with an entry.
pub fn put_doc_status(path: &str, previous: Option<&MetaEntry>, rows_updated: bool) -> Option<DocStatusRefresh> {
    if !is_markdown_file(path) {
        None
    } else if rows_updated {
        Some(DocStatusRefresh::Indexed)
    } else {
        previous.and_then(|p| p.doc_status_refresh)
    }
}

/// The entries in memory, in key order as LMDB keeps them.
#[derive(Default)]
pub struct MemoryMeta {
    entries: BTreeMap<String, MetaEntry>,
}

impl MemoryMeta {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl MetaStore for MemoryMeta {
    fn get(&self, path: &str) -> Option<MetaEntry> {
        self.entries.get(path).cloned()
    }

    fn put(&mut self, path: &str, mut entry: MetaEntry, rows_updated: bool) {
        let refresh = put_doc_status(path, self.entries.get(path), rows_updated);
        // `{ ...entry, docStatusRefresh }` only when there is one to set.
        if refresh.is_some() {
            entry.doc_status_refresh = refresh;
        }
        self.entries.insert(path.to_string(), entry);
    }

    fn delete(&mut self, path: &str) {
        self.entries.remove(path);
    }

    fn delete_prefix(&mut self, prefix: &str) {
        let keys = self.keys_with_prefix(prefix);
        for k in keys {
            self.entries.remove(&k);
        }
    }

    fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.entries.range(prefix.to_string()..).map(|(k, _)| k).take_while(|k| k.starts_with(prefix)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(hash: &str) -> MetaEntry {
        MetaEntry {
            hash: hash.into(),
            mtime_ms: 1.5,
            size: 3,
            hash_version: Some(1),
            has_vectors: Some(true),
            doc_status_refresh: None,
            generation: None,
        }
    }

    #[test]
    fn markdown_refresh_follows_put() {
        let mut m = MemoryMeta::new();
        m.put("/r/a.md", entry("x"), true);
        assert_eq!(m.get("/r/a.md").unwrap().doc_status_refresh, Some(DocStatusRefresh::Indexed));
        // An mtime stamp keeps the refresh state.
        m.put("/r/a.md", entry("x"), false);
        assert_eq!(m.get("/r/a.md").unwrap().doc_status_refresh, Some(DocStatusRefresh::Indexed));
        m.put("/r/a.ts", entry("y"), true);
        assert_eq!(m.get("/r/a.ts").unwrap().doc_status_refresh, None);
    }

    #[test]
    fn prefix_keys_and_delete() {
        let mut m = MemoryMeta::new();
        for p in ["/r/app/a", "/r/app2/b", "/r/app/c/d", "/s/x"] {
            m.put(p, entry(p), false);
        }
        assert_eq!(m.keys_with_prefix("/r/app/"), vec!["/r/app/a", "/r/app/c/d"]);
        m.delete_prefix("/r/app/");
        assert_eq!(m.keys_with_prefix("/r/"), vec!["/r/app2/b"]);
        m.delete("/s/x");
        assert_eq!(m.len(), 1);
    }
}
