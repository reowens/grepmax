//! Which projects the daemon reads, from the registry read fresh on each
//! request, as Node's 2 rules have it:
//!
//! - root validation (`eligibleProjects` in `ipc-handler.ts`,
//!   `assertReadableProject` and `isDaemonReadableProject`): a registry entry
//!   excluding failed and registration-only projects;
//! - "project not watched" (`handleDaemonSearch`): only for a root with no
//!   watcher whose status is neither `indexed` nor `pending` (gmaxd has no
//!   full index in flight, Node's `indexProgress`).
//!
//! And search's `stale_embedding` refusal, before the second rule.

use crate::generation::registry::ProjectEntry;
use crate::generation::{CHUNKER_VERSION, GEMMA2, Generation, State, compare_generation};
use anyhow::Result;

/// `STALE_EMBEDDING_HINT` as `handleDaemonSearch` words it.
pub const STALE_EMBEDDING_HINT: &str =
    "embedding generation mismatch; run gmax repair --rebuild to rebuild the whole corpus";

/// Searchable project roots.
pub fn readable(entries: &[ProjectEntry]) -> Vec<&str> {
    entries.iter().filter(|p| p.readable() && !crate::walk::private::blocked(&p.root)).map(|p| p.root.as_str()).collect()
}

/// `getProject(root)?.status`.
pub fn status<'a>(entries: &'a [ProjectEntry], root: &str) -> Option<&'a str> {
    entries.iter().find(|p| p.root == root).and_then(|p| p.status.as_deref())
}

/// The second rule: true when search answers "project not watched".
pub fn not_watched(watched: bool, status: Option<&str>) -> bool {
    !watched && !matches!(status, Some("indexed" | "pending"))
}

/// True when any of `roots` is an indexed project on a stale embedding
/// generation; a comparison that fails is an error, as Node's throws.
pub fn stale_embedding(entries: &[ProjectEntry], roots: &[&str], active: &Generation) -> Result<bool> {
    for root in roots {
        let Some(p) = entries.iter().find(|p| p.root == *root) else { continue };
        if p.status.as_deref() != Some("indexed") {
            continue;
        }
        let (_, state) = compare_generation(p, active, CHUNKER_VERSION as f64, &GEMMA2)?;
        if state == State::Stale {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::registry::project_entry;
    use crate::generation::{embedder_generation, resolve_generation};
    use serde_json::json;

    fn entry(root: &str, status: Option<&str>, g: &Generation) -> ProjectEntry {
        let mut v = json!({
            "root": root,
            "name": root.trim_start_matches('/'),
            "vectorDim": g.identity.vector_dim,
            "modelTier": g.identity.tier,
            "embedMode": "cpu",
            "lastIndexed": "2026-12-09T00:00:00.000Z",
            "embedModel": g.identity.onnx_model,
            "mlxModel": g.identity.mlx_model,
            "colbertModel": g.identity.colbert_model,
            "onnxProfile": g.identity.onnx_profile,
            "embeddingFingerprint": g.fingerprint,
            "chunkerVersion": CHUNKER_VERSION,
        });
        if let Some(s) = status {
            v["status"] = json!(s);
        }
        project_entry(&v).expect("a valid entry")
    }

    #[test]
    fn root_validation_excludes_failed_and_registration_only_projects() {
        let g = embedder_generation();
        let all = [entry("/a", Some("indexed"), &g), entry("/b", Some("error"), &g), entry("/c", Some("pending"), &g), entry("/d", None, &g), entry("/e", Some("registered"), &g)];
        assert_eq!(readable(&all), ["/a", "/c", "/d"]);
        assert_eq!(status(&all, "/b"), Some("error"));
        assert_eq!(status(&all, "/z"), None);
    }

    #[test]
    fn not_watched_only_without_a_watcher_and_not_indexed_or_pending() {
        assert!(!not_watched(false, Some("indexed")));
        assert!(!not_watched(false, Some("pending")));
        assert!(not_watched(false, Some("error")));
        assert!(not_watched(false, None));
        assert!(!not_watched(true, None));
        assert!(!not_watched(true, Some("error")));
    }

    #[test]
    fn stale_counts_only_indexed_projects_on_another_generation() {
        let active = embedder_generation();
        let mut config = serde_json::Map::new();
        config.insert("modelTier".into(), json!("standard"));
        let other = resolve_generation(&config).unwrap();
        let current = entry("/a", Some("indexed"), &active);
        let stale = entry("/b", Some("indexed"), &other);
        let stale_pending = entry("/c", Some("pending"), &other);
        let all = [current, stale, stale_pending];
        assert!(!stale_embedding(&all, &["/a"], &active).unwrap());
        assert!(!stale_embedding(&all, &["/c", "/z"], &active).unwrap());
        assert!(stale_embedding(&all, &["/a", "/b"], &active).unwrap());
    }
}
