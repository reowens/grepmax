//! The PageRank tiebreaker (`src/lib/search/pagerank.ts`), on only with
//! `GMAX_PAGERANK=1` and a path prefix. Scores come from Node's disk cache
//! under `<GMAX_HOME or ~/.gmax>/pagerank/` when a fresh one exists; gmaxd
//! never writes that cache (the store's daemon owns it). With no fresh cache
//! it builds the graph from the store and keeps the scores in memory only.
//!
//! The float sums follow node order, which is the order defined symbols first
//! appear in the scan, so nodes and edges keep insertion order.

use crate::store::{Store, collect};
use anyhow::Result;
use arrow_array::{Array, LargeStringArray, ListArray, StringArray, StringViewArray};
use indexmap::{IndexMap, IndexSet};
use lancedb::query::{QueryBase, Select};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const DAMPING: f64 = 0.85;
const MAX_ITER: usize = 50;
const TOL: f64 = 1e-6;
const DEFAULT_TTL_MS: f64 = 60.0 * 60.0 * 1000.0;
pub const ROW_LIMIT: usize = 500_000;
pub const MEMORY_CACHE_MAX: usize = 8;

#[derive(Default)]
pub struct Graph {
    pub nodes: IndexSet<String>,
    pub edges: IndexMap<String, IndexSet<String>>,
}

impl Graph {
    /// One row of `buildGraphFromDb`: its defined symbols become nodes and,
    /// when it references anything, each gets an edge to every reference.
    pub fn add_row(&mut self, defs: &[String], refs: &[String]) {
        for d in defs {
            self.nodes.insert(d.clone());
        }
        if refs.is_empty() {
            return;
        }
        for d in defs {
            let set = self.edges.entry(d.clone()).or_default();
            for r in refs {
                set.insert(r.clone());
            }
        }
    }
}

/// `computePageRank`.
pub fn compute(graph: &Graph) -> IndexMap<String, f64> {
    let n = graph.nodes.len();
    let mut result = IndexMap::new();
    if n == 0 {
        return result;
    }
    let mut out_neighbors: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (src, targets) in &graph.edges {
        let Some(si) = graph.nodes.get_index_of(src) else { continue };
        let mut seen = std::collections::HashSet::new();
        for tgt in targets {
            let Some(ti) = graph.nodes.get_index_of(tgt) else { continue };
            if ti == si || !seen.insert(ti) {
                continue;
            }
            out_neighbors[si].push(ti);
        }
    }
    let out_degree: Vec<usize> = out_neighbors.iter().map(|v| v.len()).collect();
    let mut in_neighbors: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, outs) in out_neighbors.iter().enumerate() {
        for &j in outs {
            in_neighbors[j].push(i);
        }
    }
    let nf = n as f64;
    let mut pr = vec![1.0 / nf; n];
    let mut next = vec![0.0; n];
    let teleport = (1.0 - DAMPING) / nf;
    for _ in 0..MAX_ITER {
        let mut dangling = 0.0;
        for i in 0..n {
            if out_degree[i] == 0 {
                dangling += pr[i];
            }
        }
        let dangling_share = (DAMPING * dangling) / nf;
        for i in 0..n {
            let mut sum = 0.0;
            for &j in &in_neighbors[i] {
                sum += pr[j] / out_degree[j] as f64;
            }
            next[i] = teleport + dangling_share + DAMPING * sum;
        }
        let mut delta = 0.0;
        for i in 0..n {
            delta += (next[i] - pr[i]).abs();
        }
        std::mem::swap(&mut pr, &mut next);
        if delta < TOL {
            break;
        }
    }
    for (i, node) in graph.nodes.iter().enumerate() {
        result.insert(node.clone(), pr[i]);
    }
    result
}

/// `pageRankBoostForSymbols`: the best score among the symbols over the max.
pub fn boost_for_symbols(symbols: &[String], scores: &HashMap<String, f64>, max: f64) -> f64 {
    if symbols.is_empty() || max <= 0.0 {
        return 0.0;
    }
    let mut best = 0.0;
    for s in symbols {
        if let Some(&v) = scores.get(s) {
            if v > best {
                best = v;
            }
        }
    }
    best / max
}

#[derive(Clone)]
pub struct Scores {
    pub scores: Arc<HashMap<String, f64>>,
    pub max: f64,
    computed_at_ms: f64,
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

/// `GMAX_PAGERANK_TTL_MS` when a positive integer, else one hour.
fn ttl_ms() -> f64 {
    match crate::rank::env_int("GMAX_PAGERANK_TTL_MS") {
        Some(v) if v > 0 => v as f64,
        _ => DEFAULT_TTL_MS,
    }
}

/// `PATHS.globalRoot`: `GMAX_HOME` resolved, else `~/.gmax`.
pub fn global_root() -> PathBuf {
    match std::env::var("GMAX_HOME").ok().filter(|v| !v.is_empty()) {
        Some(h) => PathBuf::from(crate::paths::resolve(".", &h)),
        None => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".gmax"),
    }
}

/// `cachePathFor`: the first 16 hex digits of the prefix's SHA-1.
pub fn cache_path(root: &Path, prefix: &str) -> PathBuf {
    let hex = sha1_smol::Sha1::from(prefix.as_bytes()).digest().to_string();
    root.join("pagerank").join(format!("{}.json", &hex[..16]))
}

/// `Number(v)` for the values a cache file can hold.
fn js_number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) => {
            let t = crate::rank::js_trim(s);
            if t.is_empty() { 0.0 } else { t.parse().unwrap_or(f64::NAN) }
        }
        _ => f64::NAN,
    }
}

/// `readDiskCache`: a cache file younger than the TTL, or None.
pub fn read_disk_cache(root: &Path, prefix: &str, now: f64, ttl: f64) -> Option<Scores> {
    let text = std::fs::read_to_string(cache_path(root, prefix)).ok()?;
    let data: Value = serde_json::from_str(&text).ok()?;
    let computed = chrono::DateTime::parse_from_rfc3339(data.get("computedAt")?.as_str()?).ok()?;
    let computed_at_ms = computed.timestamp_millis() as f64;
    if now - computed_at_ms > ttl {
        return None;
    }
    let mut scores = HashMap::new();
    let mut max = 0.0;
    for (k, v) in data.get("scores")?.as_object()? {
        let n = js_number(v);
        if !n.is_finite() {
            continue;
        }
        scores.insert(k.clone(), n);
        if n > max {
            max = n;
        }
    }
    Some(Scores { scores: Arc::new(scores), max, computed_at_ms })
}

fn strings(col: Option<&Arc<dyn Array>>, i: usize) -> Vec<String> {
    let Some(list) = col.and_then(|c| c.as_any().downcast_ref::<ListArray>()) else { return Vec::new() };
    if list.is_null(i) {
        return Vec::new();
    }
    let v = list.value(i);
    let any = v.as_any();
    (0..v.len())
        .filter(|&j| !v.is_null(j))
        .filter_map(|j| {
            if let Some(a) = any.downcast_ref::<StringArray>() {
                Some(a.value(j).to_string())
            } else if let Some(a) = any.downcast_ref::<LargeStringArray>() {
                Some(a.value(j).to_string())
            } else {
                any.downcast_ref::<StringViewArray>().map(|a| a.value(j).to_string())
            }
        })
        .collect()
}

/// `buildGraphFromDb`: every row under the prefix, capped at `ROW_LIMIT`.
pub async fn build_graph(store: &Store, prefix: &str) -> Result<Graph> {
    let prefix = crate::verbs::with_slash(prefix);
    let q = store
        .table
        .query()
        .select(Select::columns(&["defined_symbols", "referenced_symbols"]))
        .only_if(crate::verbs::path_starts_with(&prefix))
        .limit(ROW_LIMIT);
    let mut graph = Graph::default();
    for b in collect(&q).await? {
        let (defs, refs) = (b.column_by_name("defined_symbols"), b.column_by_name("referenced_symbols"));
        for i in 0..b.num_rows() {
            graph.add_row(&strings(defs, i), &strings(refs, i));
        }
    }
    Ok(graph)
}

/// The in-memory score maps, most recently used last.
static MEMORY: Mutex<Vec<(String, Scores)>> = Mutex::new(Vec::new());
/// Cold lookups wait on one another, so a prefix is scanned once.
static COLD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn memory_get(prefix: &str, now: f64, ttl: f64) -> Option<Scores> {
    let mut mem = MEMORY.lock().ok()?;
    let i = mem.iter().position(|(k, _)| k == prefix)?;
    let entry = mem.remove(i);
    if now - entry.1.computed_at_ms >= ttl {
        return None;
    }
    let scores = entry.1.clone();
    mem.push(entry);
    Some(scores)
}

fn memory_set(prefix: &str, scores: Scores, now: f64, ttl: f64) {
    let Ok(mut mem) = MEMORY.lock() else { return };
    mem.retain(|(k, _)| k != prefix);
    mem.push((prefix.to_string(), scores));
    mem.retain(|(_, v)| now - v.computed_at_ms < ttl);
    while mem.len() > MEMORY_CACHE_MAX {
        mem.remove(0);
    }
}

/// `loadOrComputePageRank`, without the disk write.
pub async fn load_or_compute(store: &Store, prefix: &str) -> Result<Scores> {
    let ttl = ttl_ms();
    if let Some(s) = memory_get(prefix, now_ms(), ttl) {
        return Ok(s);
    }
    let _cold = COLD.lock().await;
    if let Some(s) = memory_get(prefix, now_ms(), ttl) {
        return Ok(s);
    }
    if let Some(disk) = read_disk_cache(&global_root(), prefix, now_ms(), ttl) {
        memory_set(prefix, disk.clone(), now_ms(), ttl);
        return Ok(disk);
    }
    let graph = build_graph(store, prefix).await?;
    let computed = compute(&graph);
    let max = computed.values().fold(0.0_f64, |m, &v| if v > m { v } else { m });
    let scores = Scores { scores: Arc::new(computed.into_iter().collect()), max, computed_at_ms: now_ms() };
    memory_set(prefix, scores.clone(), now_ms(), ttl);
    Ok(scores)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(nodes: &[&str], edges: &[(&str, &[&str])]) -> Graph {
        let mut g = Graph::default();
        for n in nodes {
            g.nodes.insert(n.to_string());
        }
        for (src, tgts) in edges {
            g.edges.insert(src.to_string(), tgts.iter().map(|t| t.to_string()).collect());
        }
        g
    }

    // The cases of tests/pagerank.test.ts.
    #[test]
    fn empty_graph() {
        assert!(compute(&Graph::default()).is_empty());
    }

    #[test]
    fn ring_is_uniform() {
        let g = graph(&["A", "B", "C", "D"], &[("A", &["B"]), ("B", &["C"]), ("C", &["D"]), ("D", &["A"])]);
        for v in compute(&g).values() {
            assert!((v - 0.25).abs() < 5e-7);
        }
    }

    #[test]
    fn central_node_ranks_highest() {
        let g = graph(&["A", "B", "C", "D"], &[("A", &["C"]), ("B", &["C"]), ("D", &["C"]), ("C", &["A"])]);
        let r = compute(&g);
        let (a, b, c, d) = (r["A"], r["B"], r["C"], r["D"]);
        assert!(c > a && a > b && b >= d);
        assert!((d - 0.15 / 4.0).abs() < 5e-7);
        assert!((r.values().sum::<f64>() - 1.0).abs() < 5e-5);
    }

    #[test]
    fn dangling_nodes_keep_mass_and_outside_edges_are_ignored() {
        let g = graph(&["A", "B", "C"], &[("A", &["B"]), ("B", &["C"])]);
        assert!((compute(&g).values().sum::<f64>() - 1.0).abs() < 5e-5);
        let g = graph(&["A"], &[("A", &["Z", "Y"])]);
        assert!((compute(&g)["A"] - 1.0).abs() < 5e-5);
    }

    #[test]
    fn graph_from_rows() {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut g = Graph::default();
        g.add_row(&v(&["foo"]), &v(&["bar", "baz"]));
        g.add_row(&v(&["bar"]), &v(&["baz"]));
        g.add_row(&v(&["baz"]), &[]);
        g.add_row(&v(&["foo"]), &v(&["baz", "qux"]));
        assert_eq!(g.nodes.iter().collect::<Vec<_>>(), vec!["foo", "bar", "baz"]);
        assert_eq!(g.edges["foo"].iter().collect::<Vec<_>>(), vec!["bar", "baz", "qux"]);
        assert_eq!(g.edges["bar"].iter().collect::<Vec<_>>(), vec!["baz"]);
        assert!(!g.edges.contains_key("baz"));
    }

    // Node's computePageRank on this graph (6 nodes, a dangling one, a self
    // edge, a duplicate target and an edge leaving the graph), printed with
    // full precision; equal bit for bit.
    #[test]
    fn equals_node_bits() {
        let g = graph(
            &["a", "b", "c", "d", "e", "f"],
            &[("a", &["b", "c", "zz"]), ("b", &["c", "b"]), ("c", &["a", "d"]), ("d", &["a", "b", "c", "e"]), ("e", &["a"])],
        );
        let want = NODE_BITS;
        let got: Vec<f64> = compute(&g).values().copied().collect();
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g.to_bits(), w.to_bits(), "{g} != {w}");
        }
    }
    const NODE_BITS: [f64; 6] = [
        0.25340359354058872,
        0.17169921785979531,
        0.31764345685881884,
        0.16412481371423157,
        0.064002704434332550,
        0.029126213592233018,
    ];

    #[test]
    fn boost() {
        let scores: HashMap<String, f64> = [("foo".to_string(), 1.0), ("bar".to_string(), 0.4)].into();
        assert_eq!(boost_for_symbols(&[], &scores, 1.0), 0.0);
        assert_eq!(boost_for_symbols(&["unknown".into()], &scores, 1.0), 0.0);
        assert!((boost_for_symbols(&["bar".into()], &scores, 1.0) - 0.4).abs() < 1e-12);
        assert_eq!(boost_for_symbols(&["foo".into(), "bar".into()], &scores, 1.0), 1.0);
        assert_eq!(boost_for_symbols(&["foo".into()], &scores, 0.0), 0.0);
    }

    #[test]
    fn disk_cache_path_ttl_and_values() {
        let dir = std::env::temp_dir().join(format!("gmaxd-pagerank-test-{}", std::process::id()));
        let prefix = "/repo/app/";
        let file = cache_path(&dir, prefix);
        assert_eq!(file.parent().unwrap(), dir.join("pagerank"));
        assert_eq!(file.file_name().unwrap().to_str().unwrap(), format!("{}.json", NODE_SHA1_16));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{"pathPrefix":"/repo/app/","computedAt":"2026-12-09T10:00:00.000Z","nodeCount":3,"scores":{"a":0.5,"b":0.25,"c":"x"}}"#,
        )
        .unwrap();
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-09T10:00:00.000Z").unwrap().timestamp_millis() as f64;
        let s = read_disk_cache(&dir, prefix, at + 1000.0, DEFAULT_TTL_MS).unwrap();
        assert_eq!(s.max, 0.5);
        assert_eq!(s.scores.len(), 2);
        assert!(read_disk_cache(&dir, prefix, at + DEFAULT_TTL_MS + 1.0, DEFAULT_TTL_MS).is_none());
        assert!(read_disk_cache(&dir, "/other/", at, DEFAULT_TTL_MS).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
    // crypto.createHash("sha1").update("/repo/app/").digest("hex").slice(0, 16)
    const NODE_SHA1_16: &str = "fdf5327714158364";
}
