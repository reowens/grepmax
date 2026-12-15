//! `searchPausedIndex`: while paused, `search` and `search-v2` answer from
//! the full-text index alone, with no embedding, vector column, index
//! build or scan of unindexed rows (`fastSearch`). At most 20 rows, scored
//! by keyword score over the best one, each text cut to 8,192 UTF-16 units.
//! `Daemon.search` adds the root's `indexState` after the answer.
//!
//! Errors are `errorResponse`'s: a `DaemonPausedError` carries its code,
//! anything else is `{ ok: false, error }` (a `ReadVerbError`'s hint is
//! dropped there). Differs from Node: a text cut inside a surrogate pair
//! stops before the pair, where Node keeps the lone high surrogate.

use crate::daemon::commands::indexing::ops::Refusal;
use crate::daemon::eligibility;
use crate::generation::registry::load_registry;
use crate::search::num;
use futures::TryStreamExt;
use lancedb::index::scalar::FullTextSearchQuery;
use lancedb::query::{ExecutableQuery, QueryBase, QueryExecutionOptions, Select};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// `PAUSED_QUERY_TIMEOUT_MS`.
pub const PAUSED_QUERY_TIMEOUT: Duration = Duration::from_millis(2_000);
/// `PAUSED_RESULT_LIMIT`.
pub const PAUSED_RESULT_LIMIT: usize = 20;
const TEXT_UNITS: usize = 8192;
const COLUMNS: &[&str] = &[
    "path",
    "hash",
    "content",
    "start_line",
    "end_line",
    "chunk_index",
    "role",
    "defined_symbols",
    "parent_symbol",
    "_score",
];

/// The `DaemonSearchPayload` fields the paused search reads, as
/// `handleCommand` validated them.
pub struct Request<'a> {
    pub project_root: &'a str,
    pub query: &'a str,
    /// A whole number from 1 to 1,000.
    pub limit: usize,
    pub max_per_file: Option<usize>,
    pub filters: Option<&'a Value>,
    /// The contained prefix with its trailing slash.
    pub path_prefix: Option<&'a str>,
    pub include_graph: bool,
    pub include_skeletons: bool,
}

fn plain(error: impl std::fmt::Display) -> Value {
    json!({"ok": false, "error": error.to_string()})
}

/// `new QueryTimeoutError(label, ms)`'s message.
pub fn query_timeout(label: &str, ms: u128) -> String {
    format!(
        "LanceDB query timed out after {ms}ms ({label}). The store may be busy or hitting a native scan bug — retry, or run: gmax doctor"
    )
}

/// `s.slice(0, n)` in UTF-16 units, stopping before a pair it would split.
fn js_slice(s: &str, n: usize) -> &str {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        units += c.len_utf16();
        if units > n {
            return &s[..i];
        }
    }
    s
}

/// `String(v ?? "")`.
fn js_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => crate::verbs::js_to_string(v),
    }
}

/// `Number(v ?? 0)` for a cell, NaN as `None`.
fn js_num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() { Some(0.0) } else { t.parse().ok() }
        }
        _ => None,
    }
}

/// `searchPausedIndex(db, payload, reason)` and the `indexState` after it.
pub async fn search(server: &crate::Server, req: Request<'_>, reason: &str) -> Value {
    let entries = match load_registry(&server.home) {
        Ok(e) => e,
        Err(e) => return plain(format!("{e:#}")),
    };
    // `assertReadableProject` for the root and every root searched.
    let readable = eligibility::readable(&entries);
    let roots: Vec<&str> = match req.filters.and_then(|f| f.get("projectRoots")).and_then(Value::as_array) {
        Some(list) => list.iter().map(|v| v.as_str().unwrap_or("")).collect(),
        None => vec![req.project_root],
    };
    for root in std::iter::once(req.project_root).chain(roots.iter().copied()) {
        if root.is_empty() {
            return plain("missing projectRoot");
        }
        if !readable.contains(&root) {
            return plain("project not registered");
        }
    }
    if req.query.encode_utf16().count() > 4096 {
        return Refusal::paused("query exceeds 4096 characters").response();
    }
    let limit = req.limit.min(PAUSED_RESULT_LIMIT);
    // A read-only start serves no table it did not find: `adoptFTSIndex`
    // refuses a missing store folder as `getDb()` does, and a store with no
    // table on its own terms.
    let Some(store) = server.store.get() else {
        return match std::path::Path::new(server.store.dir()).exists() {
            true => plain("[vector-db] No existing table or FTS index; index maintenance is disabled"),
            false => plain(crate::daemon::commands::projects::startup::no_table(server.store.dir())),
        };
    };
    // `adoptFTSIndex`: the store opened with a table, so only the index can
    // be missing.
    if !store.fts_available {
        return plain("[vector-db] FTS index not built yet; this process is not the index owner");
    }
    let prefix = match req.path_prefix {
        Some(p) => p.to_string(),
        None => format!("{}/", req.project_root.strip_suffix('/').unwrap_or(req.project_root)),
    };
    let has_roots = req.filters.and_then(|f| f.get("projectRoots")).is_some_and(|v| !v.is_null());
    let where_clause = crate::rank::build_where_clause((!has_roots).then_some(prefix.as_str()), req.filters);
    let mut query = store
        .table
        .query()
        .full_text_search(FullTextSearchQuery::new(req.query.to_string()))
        .fast_search()
        .select(Select::columns(COLUMNS))
        .limit(PAUSED_RESULT_LIMIT);
    if let Some(w) = &where_clause {
        query = query.only_if(w);
    }
    let mut options = QueryExecutionOptions::default();
    options.timeout = Some(PAUSED_QUERY_TIMEOUT);
    let started = Instant::now();
    let batches = async { query.execute_with_options(options).await?.try_collect::<Vec<_>>().await }.await;
    let batches = match batches {
        Ok(b) => b,
        Err(_) if started.elapsed() >= PAUSED_QUERY_TIMEOUT => {
            return plain(query_timeout("paused keyword search", PAUSED_QUERY_TIMEOUT.as_millis()));
        }
        Err(e) => return plain(e),
    };
    let rows = crate::verbs::json_rows(&batches);
    let score = |r: &Map<String, Value>| js_num(r.get("_score")).filter(|s| !s.is_nan()).unwrap_or(0.0);
    let best = rows.iter().map(score).fold(1.0_f64, f64::max);
    let mut data = Vec::new();
    let mut counts: std::collections::HashMap<String, usize> = Default::default();
    for row in &rows {
        let path = js_str(row.get("path"));
        let count = counts.get(&path).copied().unwrap_or(0);
        if req.max_per_file.is_some_and(|m| count >= m) {
            continue;
        }
        counts.insert(path.clone(), count + 1);
        let content = js_str(row.get("content"));
        let n = |k: &str| num(js_num(row.get(k)).unwrap_or(f64::NAN));
        let defined: Vec<Value> = match row.get("defined_symbols") {
            Some(Value::Array(items)) => items.iter().filter(|s| s.is_string()).cloned().collect(),
            _ => Vec::new(),
        };
        let mut chunk = Map::new();
        chunk.insert("type".into(), json!("text"));
        chunk.insert("text".into(), json!(js_slice(&content, TEXT_UNITS)));
        chunk.insert("score".into(), num(score(row) / best));
        chunk.insert("metadata".into(), json!({"path": path, "hash": js_str(row.get("hash"))}));
        chunk.insert("generated_metadata".into(), json!({"start_line": n("start_line"), "end_line": n("end_line")}));
        chunk.insert("chunk_index".into(), n("chunk_index"));
        chunk.insert("role".into(), json!(js_str(row.get("role"))));
        chunk.insert("parent_symbol".into(), json!(js_str(row.get("parent_symbol"))));
        chunk.insert("defined_symbols".into(), Value::Array(defined));
        data.push(Value::Object(chunk));
        if data.len() >= limit {
            break;
        }
    }
    let mut warnings = vec![json!(format!(
        "Keyword search only; embeddings and indexing are paused: {reason}. Results use the retained FTS index and keyword scores; unindexed rows are excluded."
    ))];
    if req.limit > limit {
        warnings.push(json!(format!("Paused search is limited to {limit} results.")));
    }
    if req.include_graph || req.include_skeletons {
        warnings.push(json!("Inline graph/skeleton enrichment is paused; use bounded file lookups."));
    }
    let status = eligibility::status(&entries, req.project_root);
    json!({
        "ok": true,
        "data": data,
        "warnings": warnings,
        "indexState": server.projects.index_state(req.project_root, status),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_count_utf16_units() {
        assert_eq!(js_slice("abc", 2), "ab");
        assert_eq!(js_slice("abc", 8), "abc");
        // "é" is 1 unit, the emoji 2.
        assert_eq!(js_slice("é😀x", 3), "é😀");
        assert_eq!(js_slice("é😀x", 2), "é");
    }

    #[test]
    fn cells_read_as_js_reads_them() {
        assert_eq!(js_str(None), "");
        assert_eq!(js_str(Some(&Value::Null)), "");
        assert_eq!(js_str(Some(&json!("DEFINITION"))), "DEFINITION");
        assert_eq!(js_num(None), Some(0.0));
        assert_eq!(js_num(Some(&json!(7))), Some(7.0));
        assert!(query_timeout("paused keyword search", 2000).starts_with("LanceDB query timed out after 2000ms (paused"));
    }
}
