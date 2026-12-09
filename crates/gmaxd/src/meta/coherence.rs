//! `src/lib/index/cache-coherence.ts`: whether a MetaCache entry still stands
//! for the rows the store holds, and what to do when it does not.

use super::codec::JsValue;
use super::entry::{HAS_VECTORS, HASH_VERSION, MetaEntry};
use crate::index::meta_port::is_markdown_file;

pub const CURRENT_META_HASH_VERSION: f64 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Reconciliation {
    Current,
    Stamp(MetaEntry),
    Reprocess { must_rewrite_vectors: bool },
}

fn is_current_hash_version(entry: &MetaEntry) -> bool {
    entry.hash_version() == Some(CURRENT_META_HASH_VERSION)
}

fn uses_legacy_markdown_hash(file_path: &str, entry: &MetaEntry) -> bool {
    !is_current_hash_version(entry) && is_markdown_file(file_path)
}

/// `isOffGeneration`: `target` is the mark a migrating project's files must
/// carry, or `None` when it is not migrating. An entry with no mark reads as
/// the old generation.
pub fn is_off_generation(entry: Option<&MetaEntry>, target: Option<&str>) -> bool {
    match (entry, target) {
        (Some(e), Some(t)) => e.generation() != Some(t),
        _ => false,
    }
}

/// `isMetaEntryCacheCurrent`.
pub fn is_meta_entry_cache_current(entry: Option<&MetaEntry>, _file_path: &str, target: Option<&str>) -> bool {
    let Some(e) = entry else { return false };
    !is_off_generation(entry, target)
        && is_current_hash_version(e)
        && e.has_vectors().is_some()
        && e.doc_status_refresh() != Some("pending")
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

    // Rows from another generation are re-embedded whole; none are reused.
    if e.doc_status_refresh() == Some("pending") || is_off_generation(entry, target) {
        return Reconciliation::Reprocess { must_rewrite_vectors: true };
    }

    let explicit = e.has_vectors();
    if explicit == Some(true) && !vector_present
        || explicit == Some(false) && vector_present
        || explicit.is_none() && !vector_present
    {
        return Reconciliation::Reprocess { must_rewrite_vectors: true };
    }

    // `entry.hashVersion !== undefined`: an absent or undefined field passes.
    let has_hash_version = !matches!(e.get(HASH_VERSION), None | Some(JsValue::Undefined));
    if has_hash_version && !is_current_hash_version(e) {
        return Reconciliation::Reprocess { must_rewrite_vectors: false };
    }

    if uses_legacy_markdown_hash(file_path, e) {
        return Reconciliation::Reprocess { must_rewrite_vectors: false };
    }

    if !is_current_hash_version(e) || explicit.is_none() {
        let stamped = e
            .with(HASH_VERSION, JsValue::Number(CURRENT_META_HASH_VERSION))
            .with(HAS_VECTORS, JsValue::Bool(vector_present));
        return Reconciliation::Stamp(stamped);
    }

    Reconciliation::Current
}
