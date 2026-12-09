//! The MetaCache rules both indexing paths read: `cache-coherence.ts`
//! (`isOffGeneration`, `isMetaEntryCacheCurrent`, `reconcileMetaEntry`) and
//! `isFileCached` from `utils/cache-check.ts`.

use super::meta_port::{DocStatusRefresh, MetaEntry, is_markdown_file};

/// `CURRENT_META_HASH_VERSION`.
pub const CURRENT_META_HASH_VERSION: u32 = 1;

/// `isFileCached`: millisecond-truncated mtime and size.
pub fn is_file_cached(cached: Option<&MetaEntry>, mtime_ms: f64, size: u64) -> bool {
    cached.is_some_and(|c| c.mtime_ms.trunc() == mtime_ms.trunc() && c.size == size)
}

/// `isOffGeneration`.
pub fn is_off_generation(entry: Option<&MetaEntry>, target: Option<&str>) -> bool {
    match (target, entry) {
        (Some(t), Some(e)) => e.generation.as_deref() != Some(t),
        _ => false,
    }
}

/// `isMetaEntryCacheCurrent`.
pub fn is_meta_entry_cache_current(entry: Option<&MetaEntry>, target: Option<&str>) -> bool {
    !is_off_generation(entry, target)
        && entry.is_some_and(|e| {
            e.hash_version == Some(CURRENT_META_HASH_VERSION)
                && e.has_vectors.is_some()
                && e.doc_status_refresh != Some(DocStatusRefresh::Pending)
        })
}

#[derive(Debug, PartialEq)]
pub enum Reconciliation {
    Current,
    Stamp(MetaEntry),
    Reprocess { must_rewrite_vectors: bool },
}

/// `reconcileMetaEntry`.
pub fn reconcile_meta_entry(
    file_path: &str,
    entry: Option<&MetaEntry>,
    vector_present: bool,
    target: Option<&str>,
) -> Reconciliation {
    let Some(e) = entry else {
        return Reconciliation::Reprocess { must_rewrite_vectors: vector_present };
    };
    if e.doc_status_refresh == Some(DocStatusRefresh::Pending) || is_off_generation(entry, target) {
        return Reconciliation::Reprocess { must_rewrite_vectors: true };
    }
    let explicit = e.has_vectors.is_some();
    if (e.has_vectors == Some(true) && !vector_present)
        || (e.has_vectors == Some(false) && vector_present)
        || (!explicit && !vector_present)
    {
        return Reconciliation::Reprocess { must_rewrite_vectors: true };
    }
    if e.hash_version.is_some_and(|v| v != CURRENT_META_HASH_VERSION) {
        return Reconciliation::Reprocess { must_rewrite_vectors: false };
    }
    // usesLegacyMarkdownHash: here the version can only be absent.
    if e.hash_version != Some(CURRENT_META_HASH_VERSION) && is_markdown_file(file_path) {
        return Reconciliation::Reprocess { must_rewrite_vectors: false };
    }
    if e.hash_version != Some(CURRENT_META_HASH_VERSION) || !explicit {
        return Reconciliation::Stamp(MetaEntry {
            hash_version: Some(CURRENT_META_HASH_VERSION),
            has_vectors: Some(vector_present),
            ..e.clone()
        });
    }
    Reconciliation::Current
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(hash_version: Option<u32>, has_vectors: Option<bool>) -> MetaEntry {
        MetaEntry {
            hash: "h".into(),
            mtime_ms: 10.7,
            size: 4,
            hash_version,
            has_vectors,
            doc_status_refresh: None,
            generation: Some("g1".into()),
        }
    }

    #[test]
    fn reconciles_as_node() {
        use Reconciliation::*;
        assert_eq!(reconcile_meta_entry("/r/a.ts", None, true, None), Reprocess { must_rewrite_vectors: true });
        assert_eq!(reconcile_meta_entry("/r/a.ts", Some(&entry(Some(1), Some(true))), true, None), Current);
        assert_eq!(
            reconcile_meta_entry("/r/a.ts", Some(&entry(Some(1), Some(true))), false, None),
            Reprocess { must_rewrite_vectors: true }
        );
        assert_eq!(
            reconcile_meta_entry("/r/a.ts", Some(&entry(Some(1), Some(true))), true, Some("g2")),
            Reprocess { must_rewrite_vectors: true }
        );
        assert_eq!(
            reconcile_meta_entry("/r/a.ts", Some(&entry(Some(0), Some(true))), true, None),
            Reprocess { must_rewrite_vectors: false }
        );
        assert_eq!(reconcile_meta_entry("/r/a.md", Some(&entry(None, Some(true))), true, None), Reprocess {
            must_rewrite_vectors: false
        });
        assert_eq!(
            reconcile_meta_entry("/r/a.ts", Some(&entry(None, None)), true, None),
            Stamp(entry(Some(1), Some(true)))
        );
    }

    #[test]
    fn cache_checks() {
        let e = entry(Some(1), Some(false));
        assert!(is_file_cached(Some(&e), 10.2, 4));
        assert!(!is_file_cached(Some(&e), 11.0, 4));
        assert!(!is_file_cached(None, 10.0, 4));
        assert!(is_meta_entry_cache_current(Some(&e), None));
        assert!(is_meta_entry_cache_current(Some(&e), Some("g1")));
        assert!(!is_meta_entry_cache_current(Some(&e), Some("g2")));
        assert!(!is_meta_entry_cache_current(Some(&entry(Some(1), None)), None));
    }
}
