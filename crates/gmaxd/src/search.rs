//! A port of `Searcher.search` (`src/lib/search/searcher.ts`), stage by stage:
//! full-text and dense retrieval, reciprocal rank fusion, the concentration
//! gate, stage 2, ColBERT rerank, structure boosts, dedup, the per-file cap
//! and the display rows. Scores stay in f64 as JavaScript numbers do, and each
//! sort keeps the tie order of the TypeScript: full-text hits and the fused
//! list by score then id, the scored list by score only (a stable sort).
//! Seeds lift fusion scores as `seed-weight.ts` does (see `seed.rs`), and
//! `GMAX_PAGERANK=1` adds the PageRank tiebreaker (see `pagerank.rs`).

use crate::encode::{COLBERT_DIM, Encoder, QueryEncoding};
use crate::rank::{self, Intent, Preference};
use crate::store::{Store, collect};
use anyhow::{Result, anyhow};
use arrow_array::{
    Array, BinaryArray, BooleanArray, Float32Array, Float64Array, Int32Array, LargeBinaryArray, LargeStringArray,
    ListArray, RecordBatch, StringArray, StringViewArray, UInt64Array,
};
use lancedb::index::scalar::FullTextSearchQuery;
use lancedb::query::{QueryBase, Select};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const SHORT_CONTENT_LENGTH: usize = 50;
const RRF_K: f64 = 60.0;

#[derive(Clone, Debug, Default)]
pub struct Cand {
    pub id: Option<String>,
    pub rowid: Option<u64>,
    pub path: Option<String>,
    pub hash: Option<String>,
    pub chunk_index: Option<i32>,
    pub start_line: Option<i32>,
    pub end_line: Option<i32>,
    pub is_anchor: Option<bool>,
    pub chunk_type: Option<String>,
    pub role: Option<String>,
    pub complexity: Option<f32>,
    pub is_exported: Option<bool>,
    pub content: Option<String>,
    pub parent_symbol: Option<String>,
    pub referenced_symbols: Option<Vec<String>>,
    pub doc_status: Option<String>,
    pub defined_symbols: Option<Vec<String>>,
    /// `_distance` for the vector stage, `_score` for full text.
    pub stage_score: Option<f64>,
    pub colbert: Option<Vec<i8>>,
    pub colbert_scale: Option<f64>,
    pub display: Option<Display>,
}

#[derive(Clone, Debug, Default)]
pub struct Display {
    pub content: Option<String>,
    pub defined_symbols: Option<Vec<String>>,
    pub parent_symbol: Option<String>,
    pub imports: Option<Vec<String>>,
    pub exports: Option<Vec<String>>,
    pub summary: Option<String>,
}

impl Cand {
    /// `doc.id || `${doc.path}:${doc.chunk_index}``.
    pub fn key(&self) -> String {
        match self.id.as_deref() {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => format!(
                "{}:{}",
                self.path.as_deref().unwrap_or("undefined"),
                self.chunk_index.map(|v| v.to_string()).unwrap_or_else(|| "null".into())
            ),
        }
    }
    fn path(&self) -> &str {
        self.path.as_deref().unwrap_or("")
    }
    fn start(&self) -> i64 {
        self.start_line.unwrap_or(0) as i64
    }
    fn end(&self) -> i64 {
        self.end_line.unwrap_or(0) as i64
    }
    fn defined(&self) -> &[String] {
        self.defined_symbols.as_deref().unwrap_or(&[])
    }
}

// ---------- Arrow reading ----------

fn str_at(col: &dyn Array, i: usize) -> Option<String> {
    if col.is_null(i) {
        return None;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<StringArray>() {
        return Some(a.value(i).to_string());
    }
    if let Some(a) = any.downcast_ref::<LargeStringArray>() {
        return Some(a.value(i).to_string());
    }
    if let Some(a) = any.downcast_ref::<StringViewArray>() {
        return Some(a.value(i).to_string());
    }
    None
}

fn list_at(col: &dyn Array, i: usize) -> Option<Vec<String>> {
    if col.is_null(i) {
        return None;
    }
    let list = col.as_any().downcast_ref::<ListArray>()?;
    let v = list.value(i);
    Some((0..v.len()).filter_map(|j| str_at(v.as_ref(), j)).collect())
}

fn bytes_at(col: &dyn Array, i: usize) -> Option<Vec<i8>> {
    if col.is_null(i) {
        return None;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<BinaryArray>() {
        return Some(a.value(i).iter().map(|&b| b as i8).collect());
    }
    if let Some(a) = any.downcast_ref::<LargeBinaryArray>() {
        return Some(a.value(i).iter().map(|&b| b as i8).collect());
    }
    None
}

fn f64_at(col: &dyn Array, i: usize) -> Option<f64> {
    if col.is_null(i) {
        return None;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Float32Array>() {
        return Some(a.value(i) as f64);
    }
    if let Some(a) = any.downcast_ref::<Float64Array>() {
        return Some(a.value(i));
    }
    None
}

fn rows(batches: &[RecordBatch]) -> Vec<Cand> {
    let mut out = Vec::new();
    for b in batches {
        let c = |n: &str| b.column_by_name(n).cloned();
        let (id, rowid, path, hash) = (c("id"), c("_rowid"), c("path"), c("hash"));
        let (chunk_index, start, end) = (c("chunk_index"), c("start_line"), c("end_line"));
        let (anchor, ctype, role, complexity, exported) =
            (c("is_anchor"), c("chunk_type"), c("role"), c("complexity"), c("is_exported"));
        let (content, parent, refs, status, defined) =
            (c("content"), c("parent_symbol"), c("referenced_symbols"), c("doc_status"), c("defined_symbols"));
        let (distance, score) = (c("_distance"), c("_score"));
        let (colbert, scale) = (c("colbert"), c("colbert_scale"));
        let (imports, exports, summary) = (c("imports"), c("exports"), c("summary"));
        let int = |a: &Option<arrow_array::ArrayRef>, i: usize| {
            a.as_ref().and_then(|a| {
                (!a.is_null(i)).then(|| a.as_any().downcast_ref::<Int32Array>().map(|x| x.value(i))).flatten()
            })
        };
        let boolean = |a: &Option<arrow_array::ArrayRef>, i: usize| {
            a.as_ref().and_then(|a| {
                (!a.is_null(i)).then(|| a.as_any().downcast_ref::<BooleanArray>().map(|x| x.value(i))).flatten()
            })
        };
        let s = |a: &Option<arrow_array::ArrayRef>, i: usize| a.as_ref().and_then(|a| str_at(a.as_ref(), i));
        let l = |a: &Option<arrow_array::ArrayRef>, i: usize| a.as_ref().and_then(|a| list_at(a.as_ref(), i));
        let f = |a: &Option<arrow_array::ArrayRef>, i: usize| a.as_ref().and_then(|a| f64_at(a.as_ref(), i));
        for i in 0..b.num_rows() {
            let display = (imports.is_some() || summary.is_some()).then(|| Display {
                content: s(&content, i),
                defined_symbols: l(&defined, i),
                parent_symbol: s(&parent, i),
                imports: l(&imports, i),
                exports: l(&exports, i),
                summary: s(&summary, i),
            });
            out.push(Cand {
                id: s(&id, i),
                rowid: rowid
                    .as_ref()
                    .and_then(|a| a.as_any().downcast_ref::<UInt64Array>().map(|x| x.value(i))),
                path: s(&path, i),
                hash: s(&hash, i),
                chunk_index: int(&chunk_index, i),
                start_line: int(&start, i),
                end_line: int(&end, i),
                is_anchor: boolean(&anchor, i),
                chunk_type: s(&ctype, i),
                role: s(&role, i),
                complexity: f(&complexity, i).map(|v| v as f32),
                is_exported: boolean(&exported, i),
                content: s(&content, i),
                parent_symbol: s(&parent, i),
                referenced_symbols: l(&refs, i),
                doc_status: s(&status, i),
                defined_symbols: l(&defined, i),
                stage_score: f(&distance, i).or_else(|| f(&score, i)),
                colbert: colbert.as_ref().and_then(|a| bytes_at(a.as_ref(), i)),
                colbert_scale: f(&scale, i),
                display,
            });
        }
    }
    out
}

// ---------- request ----------

pub struct SearchOptions {
    pub rerank: bool,
    pub explain: bool,
    pub diagnostics: bool,
    pub max_per_file: Option<usize>,
    pub history: bool,
    pub project_root: Option<String>,
    pub seeds: crate::seed::SeedContext,
    /// Gate-only: every vector and full-text hit with its stage score.
    pub debug_stages: bool,
}

pub struct SearchResponse {
    pub data: Vec<Value>,
    pub warnings: Vec<String>,
    pub diagnostics: Option<Value>,
    pub debug_stages: Option<Value>,
    pub timings: Timings,
}

#[derive(Default, Clone, Copy)]
pub struct Timings {
    pub encode_ms: u128,
    pub vector_ms: u128,
    pub fts_ms: u128,
    pub rerank_ms: u128,
    pub total_ms: u128,
}

/// `Number.parseInt(env) > 0 ? env : fallback`.
fn env_pos_int(name: &str, fallback: usize) -> usize {
    match rank::env_int(name) {
        Some(n) if n > 0 => n as usize,
        _ => fallback,
    }
}

fn by_key(a: &str, b: &str) -> std::cmp::Ordering {
    a.cmp(b)
}

/// Rows fetched past the full-text cut: LanceDB returns any of the rows tied
/// at the cut, so the cut is made after ordering by score, then id.
const FTS_CUT_SLACK: usize = 64;

fn fts_order(a: &Cand, b: &Cand) -> std::cmp::Ordering {
    b.stage_score
        .unwrap_or(0.0)
        .partial_cmp(&a.stage_score.unwrap_or(0.0))
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| by_key(a.id.as_deref().unwrap_or(""), b.id.as_deref().unwrap_or("")))
}

/// The top `limit` full-text rows, the same rows on every run: a tie that
/// reaches the end of the fetch fetches twice as many, up to 8 times `limit`.
async fn settled_fts(fq: &lancedb::query::Query, limit: usize) -> Result<Vec<Cand>> {
    let mut n = limit + FTS_CUT_SLACK;
    loop {
        let mut v = rows(&collect(&fq.clone().limit(n)).await?);
        v.sort_by(fts_order);
        if cut_settled(&v, limit, n) {
            v.truncate(limit);
            return Ok(v);
        }
        n *= 2;
    }
}

fn cut_settled(v: &[Cand], limit: usize, fetched: usize) -> bool {
    let score = |i: usize| v[i].stage_score.unwrap_or(0.0);
    v.len() < fetched || v.len() <= limit || fetched >= limit * 8 || score(limit - 1) != score(fetched - 1)
}

/// Request-local stage ranks (`SearchDiagnosticCollector`).
#[derive(Default)]
struct Diag {
    ranks: HashMap<&'static str, HashMap<String, usize>>,
    cohort: Vec<Cand>,
    total: usize,
    file_limited: HashSet<String>,
}

const STAGES: [&str; 10] = ["vector", "fts", "rrf", "fusion", "stage1", "pooled", "rerank", "scored", "dedup", "final"];
const RANKING_KEYS: [&str; 21] = [
    "GMAX_PRE_K",
    "GMAX_STAGE1_K",
    "GMAX_STAGE2_K",
    "GMAX_RERANK_TOP",
    "GMAX_RERANK_BLEND",
    "GMAX_MAX_PER_FILE",
    "GMAX_DEF_BOOST",
    "GMAX_CONCENTRATION_THRESHOLD",
    "GMAX_ANCHOR_PENALTY",
    "GMAX_TEST_PENALTY",
    "GMAX_DOC_PENALTY",
    "GMAX_ARCHIVE_PENALTY",
    "GMAX_PAGERANK",
    "GMAX_PR_WEIGHT",
    "GMAX_SEED_FILE_W",
    "GMAX_SEED_SYMBOL_DEF_W",
    "GMAX_SEED_SYMBOL_REF_W",
    "GMAX_SEED_MAX_RANK",
    "GMAX_ANN",
    "GMAX_ANN_NPROBES",
    "GMAX_ANN_MAX_NPROBES",
];

impl Diag {
    fn capture<'a>(&mut self, stage: &'static str, records: impl IntoIterator<Item = &'a Cand>) {
        let mut m = HashMap::new();
        let mut list = Vec::new();
        for (i, r) in records.into_iter().enumerate() {
            m.insert(r.key(), i + 1);
            if stage == "fusion" {
                list.push(r.clone());
            }
        }
        if stage == "fusion" {
            self.total = list.len();
            list.truncate(200);
            self.cohort = list;
        }
        self.ranks.insert(stage, m);
    }

    fn has(&self, stage: &str, id: &str) -> bool {
        self.ranks.get(stage).is_some_and(|m| m.contains_key(id))
    }

    fn outcome(&self, r: &Cand) -> &'static str {
        let id = r.key();
        if self.has("final", &id) {
            "returned"
        } else if !self.has("stage1", &id) {
            "stage1-cut"
        } else if !self.has("pooled", &id) && !self.has("scored", &id) {
            "pooled-cut"
        } else if !self.has("scored", &id) {
            "not-scored"
        } else if !self.has("dedup", &id) {
            "deduplicated"
        } else if self.file_limited.contains(&id) {
            "per-file-limit"
        } else {
            "display-limit"
        }
    }

    fn finish(&self, settings: Value, gate: Value, fts: Value) -> Value {
        let mut env = Map::new();
        for k in RANKING_KEYS {
            env.insert(k.into(), std::env::var(k).map(Value::from).unwrap_or(Value::Null));
        }
        let mut stages = Map::new();
        for s in STAGES {
            stages.insert(s.into(), json!(self.ranks.get(s).map(|m| m.len()).unwrap_or(0)));
        }
        let candidates: Vec<Value> = self
            .cohort
            .iter()
            .map(|r| {
                let id = r.key();
                let mut ranks = Map::new();
                for s in STAGES {
                    ranks.insert(s.into(), json!(self.ranks.get(s).and_then(|m| m.get(&id)).copied().unwrap_or(0)));
                }
                json!({
                    "id": id,
                    "path": r.path,
                    "hash": r.hash,
                    "startLine": r.start_line.unwrap_or(0) as i64 + 1,
                    "endLine": r.end_line.unwrap_or(0) as i64 + 1,
                    "parentSymbol": r.parent_symbol.clone().unwrap_or_default(),
                    "outcome": self.outcome(r),
                    "ranks": ranks,
                })
            })
            .collect();
        json!({
            "schemaVersion": 1,
            "settings": settings,
            "gate": gate,
            "fts": fts,
            "rankingEnvironment": env,
            "stages": stages,
            "trace": {
                "cohort": "post-seed-fusion-head",
                "limit": 200,
                "total": self.total,
                "truncated": self.total > self.cohort.len(),
                "candidates": candidates,
            },
        })
    }
}

/// A JavaScript number as JSON: integral values print without a fraction.
pub fn num(v: f64) -> Value {
    if v.is_finite() && v.fract() == 0.0 && v.abs() < 9.007_199_254_740_992e15 {
        Value::from(v as i64)
    } else if v.is_finite() {
        Value::from(v)
    } else {
        Value::Null
    }
}

/// MaxSim as `rerankColbert` computes it: document rows are int8 times scale
/// over 127 stored as f32; each query row takes its best dot product (f32
/// products summed in f64) and the bests add up. Every document token counts:
/// gmax has no skip list.
fn maxsim(query: &[Vec<f32>], colbert: &[i8], scale: f64, dim: usize) -> f64 {
    if query.is_empty() {
        return 0.0;
    }
    let seq = colbert.len() / dim;
    if seq == 0 {
        return 0.0;
    }
    let doc: Vec<f32> = colbert.iter().map(|&c| ((c as f64 * scale) / 127.0) as f32).collect();
    let mut total = 0f64;
    for q in query {
        let mut best = f64::NEG_INFINITY;
        for d in 0..seq {
            let row = &doc[d * dim..(d + 1) * dim];
            let n = q.len().min(dim);
            let mut dot = 0f64;
            for k in 0..n {
                dot += q[k] as f64 * row[k] as f64;
            }
            if dot > best {
                best = dot;
            }
        }
        if best == f64::NEG_INFINITY {
            best = 0.0;
        }
        total += best;
    }
    total
}

fn lightweight_projection(columns: &[&str]) -> Vec<(String, String)> {
    columns
        .iter()
        .map(|c| {
            let expr = if *c == "content" {
                format!("CAST(left(content, {SHORT_CONTENT_LENGTH}) AS STRING)")
            } else {
                c.to_string()
            };
            (c.to_string(), expr)
        })
        .collect()
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

struct Boost {
    score: f64,
    archive: f64,
}

/// `applyStructureBoost`, multiplication for multiplication.
fn structure_boost(r: &Cand, score: f64, intent: Intent, pref: &Preference, doc_status: Option<&str>) -> Boost {
    let mut adjusted = score;
    if r.is_anchor == Some(true) {
        adjusted *= rank::env_float_or("GMAX_ANCHOR_PENALTY", 0.99);
    } else {
        let ct = r.chunk_type.as_deref().unwrap_or("");
        if ["function", "class", "method", "interface", "type_alias"].contains(&ct) {
            let mut f = 1.0f64;
            f *= 1.1;
            match r.role.as_deref() {
                Some("ORCHESTRATION") => f *= 1.5,
                Some("DEFINITION") => f *= 1.2,
                Some("IMPLEMENTATION") => f *= 1.1,
                _ => {}
            }
            let refs = r.referenced_symbols.as_ref().map(|v| v.len()).unwrap_or(0);
            if refs > 5 {
                f *= 1.1;
            }
            if refs > 15 {
                f *= 1.25;
            }
            let role = r.role.as_deref();
            if intent == Intent::Definition && role == Some("DEFINITION") {
                f *= 1.2;
            }
            if intent == Intent::Flow && role == Some("ORCHESTRATION") {
                f *= 1.4;
            }
            if intent == Intent::Usage && role == Some("IMPLEMENTATION") {
                f *= 1.2;
            }
            adjusted *= f;
        }
    }
    if rank::is_test_path(r.path()) && !pref.tests {
        adjusted *= rank::env_float_or("GMAX_TEST_PENALTY", 0.5);
    }
    if rank::is_doc_or_data(r.role.as_deref(), r.path()) && !pref.documentation {
        adjusted *= rank::env_float_or("GMAX_DOC_PENALTY", 0.6);
    }
    let archive = if doc_status.is_some() && !pref.history { archive_penalty() } else { 1.0 };
    adjusted *= archive;
    if utf16_len(r.content.as_deref().unwrap_or("")) < SHORT_CONTENT_LENGTH && r.is_exported != Some(true) {
        adjusted *= 0.9;
    }
    Boost { score: adjusted, archive }
}

fn archive_penalty() -> f64 {
    let v = rank::env_float("GMAX_ARCHIVE_PENALTY");
    if v.is_finite() && v > 0.0 && v <= 1.0 { v } else { 0.5 }
}

/// `deduplicateResults`: drop repeated ids and chunks overlapping a kept chunk
/// of the same file by more than half of the smaller one.
fn dedup(items: Vec<Scored>) -> Vec<Scored> {
    let mut seen_ids = HashSet::new();
    let mut seen: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
    let mut out = Vec::new();
    for item in items {
        if let Some(id) = item.rec.id.as_deref().filter(|s| !s.is_empty()) {
            if !seen_ids.insert(id.to_string()) {
                continue;
            }
        }
        let path = item.rec.path().to_string();
        let (start, end) = (item.rec.start(), item.rec.end());
        let range = end - start;
        let existing = seen.entry(path).or_default();
        let overlapping = existing.iter().any(|&(os, oe)| {
            let other = oe - os;
            let overlap = (end.min(oe) - start.max(os)).max(0);
            (overlap as f64) > 0.5 * (range.min(other) as f64)
        });
        if !overlapping {
            existing.push((start, end));
            out.push(item);
        }
    }
    out
}

#[derive(Clone)]
struct Scored {
    rec: Cand,
    score: f64,
    breakdown: Option<(f64, f64, f64, f64)>,
}

/// `mapRecordToChunk` plus the normalization `search` applies.
fn to_chunk(r: &Cand, raw: f64, max_score: f64, doc_status: Option<String>, breakdown: Option<(f64, f64, f64, f64)>) -> Value {
    let d = r.display.clone().unwrap_or_default();
    let content = if r.display.is_some() { d.content.clone() } else { r.content.clone() }.unwrap_or_default();
    let lines: Vec<&str> = content.split('\n').collect();
    let mut start_idx = 0usize;
    let mut in_import = false;
    for (i, raw_line) in lines.iter().enumerate() {
        let line = rank::js_trim(raw_line);
        if line.is_empty()
            || line.starts_with("// File:")
            || line.starts_with("File:")
            || line.starts_with("Imports:")
            || line.starts_with("Exports:")
            || line == "---"
            || line == "(anchor)"
            || line.starts_with("//")
        {
            continue;
        }
        if in_import {
            if line.ends_with(';') {
                in_import = false;
            }
            continue;
        }
        if line.starts_with("import ") {
            in_import = !line.ends_with(';');
            continue;
        }
        if line.starts_with("from ") {
            continue;
        }
        start_idx = i;
        break;
    }
    let body = &lines[start_idx..];
    let mut text = body.iter().take(15).cloned().collect::<Vec<_>>().join("\n");
    if body.len() > 15 {
        text.push_str(&format!("\n... (+{} more lines)", body.len() - 15));
    }
    let cap = |v: Option<&Vec<String>>| -> Value {
        let v = v.cloned().unwrap_or_default();
        if v.len() <= 10 {
            json!(v)
        } else {
            let mut out: Vec<String> = v[..10].to_vec();
            out.push(format!("... (+{} more)", v.len() - 10));
            json!(out)
        }
    };
    let start = r.start_line.unwrap_or(0) as i64;
    let end = r.end_line.map(|v| v as i64).unwrap_or(start);
    let normalized = if max_score > 0.0 { raw / max_score } else { 0.0 };
    let confidence = if normalized > 0.8 {
        "High"
    } else if normalized > 0.5 {
        "Medium"
    } else {
        "Low"
    };
    let defined = if r.display.is_some() { d.defined_symbols.as_ref() } else { r.defined_symbols.as_ref() };
    let mut m = Map::new();
    m.insert("type".into(), json!("text"));
    m.insert("text".into(), json!(rank::js_trim(&text)));
    m.insert("score".into(), num(normalized));
    m.insert(
        "metadata".into(),
        json!({"path": r.path(), "hash": r.hash.clone().unwrap_or_default(), "is_anchor": r.is_anchor == Some(true)}),
    );
    m.insert(
        "generated_metadata".into(),
        json!({"start_line": start, "end_line": end, "num_lines": (end - start + 1).max(1), "type": r.chunk_type}),
    );
    m.insert("complexity".into(), r.complexity.map(|v| num(v as f64)).unwrap_or(Value::Null));
    m.insert("is_exported".into(), json!(r.is_exported));
    m.insert("role".into(), json!(r.role));
    let parent = if r.display.is_some() { d.parent_symbol.clone() } else { r.parent_symbol.clone() };
    m.insert("parent_symbol".into(), json!(parent));
    m.insert("defined_symbols".into(), cap(defined));
    m.insert("referenced_symbols".into(), cap(r.referenced_symbols.as_ref()));
    m.insert("imports".into(), cap(d.imports.as_ref()));
    m.insert("exports".into(), cap(d.exports.as_ref()));
    if r.display.is_some() {
        m.insert("summary".into(), json!(d.summary));
    }
    m.insert("docStatus".into(), json!(doc_status));
    if let Some((rerank, fused, boost, archive)) = breakdown {
        m.insert(
            "scoreBreakdown".into(),
            json!({"rerank": num(rerank), "fused": num(fused), "boost": num(boost), "archive": num(archive), "normalized": num(normalized)}),
        );
    }
    m.insert("confidence".into(), json!(confidence));
    Value::Object(m)
}

pub async fn search(
    store: &Store,
    encoder: &Encoder,
    query: &str,
    top_k: Option<usize>,
    opts: &SearchOptions,
    filters: Option<&Value>,
    path_prefix: Option<&str>,
) -> Result<SearchResponse> {
    let embedded = embed_on(encoder, query, crate::index::pool::mlx())?;
    search_embedded(store, embedded, query, top_k.map(|k| k as f64), opts, filters, path_prefix).await
}

/// A query embedded ahead of its search: the encoding, when the embedding
/// started and how long it took.
pub struct Embedded {
    pub enc: QueryEncoding,
    pub started: std::time::Instant,
    pub encode_ms: u128,
}

/// `runSearchStage("query-embedding", ...)`'s message for a failed embed,
/// which never carries the backend's own error text.
pub const QUERY_EMBEDDING_FAILED: &str = "Query embedding failed \u{2014} search could not run; no lexical-only fallback was used. Check `gmax config` and `gmax status --json`; have the operator restore the configured backend or resolve model compatibility without switching models.";

/// `pool.encodeQuery(query)`, the search's first step, on the worker's
/// dense backend: MLX through `mlx` when given.
pub fn embed_on(encoder: &Encoder, query: &str, mlx: Option<(&crate::embed::mlx::Client, &crate::embed::mlx::Backend)>) -> Result<Embedded> {
    let started = std::time::Instant::now();
    let enc = match mlx {
        Some((client, backend)) => encoder.encode_query_mlx(query, client, backend),
        None => encoder.encode_query(query),
    };
    let enc = enc.map_err(|_| anyhow!(QUERY_EMBEDDING_FAILED))?;
    Ok(Embedded { enc, started, encode_ms: started.elapsed().as_millis() })
}

/// `limit` when [`search_embedded`] reads it as `Searcher.search` does: a
/// finite number, a fraction included unless its `limit * 5` candidates
/// pass 500 with no `GMAX_PRE_K` to replace them.
pub fn carried_limit(limit: f64) -> Option<f64> {
    let pre_k_set = rank::env_int("GMAX_PRE_K").is_some_and(|n| n > 0);
    (limit.is_finite() && (limit.fract() == 0.0 || limit * 5.0 <= 500.0 || pre_k_set)).then_some(limit)
}

/// `Searcher.search` after the query is embedded ([`embed_on`]): what runs
/// against the store. `top_k` is a JavaScript number, a fraction included;
/// one whose `top_k * 5` passes 500 needs `GMAX_PRE_K` ([`carried_limit`]).
pub async fn search_embedded(
    store: &Store,
    embedded: Embedded,
    query: &str,
    top_k: Option<f64>,
    opts: &SearchOptions,
    filters: Option<&Value>,
    path_prefix: Option<&str>,
) -> Result<SearchResponse> {
    let Embedded { enc, started: t0, encode_ms } = embedded;
    let mut timings = Timings::default();
    let final_limit = top_k.unwrap_or(10.0);
    let mut do_rerank = opts.rerank;
    let requested_rerank = do_rerank;
    let mut diag = opts.diagnostics.then(Diag::default);
    let (mut gate_evaluated, mut gate_share, mut gate_activated, mut rerank_invoked) = (false, None::<f64>, false, false);
    let intent = rank::detect_intent(query);
    let archive_roots: Vec<String> = match filters.and_then(|f| f.get("projectRoots")).and_then(|v| v.as_array()) {
        Some(list) => list.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        None => opts.project_root.clone().into_iter().collect(),
    };
    let in_archive_scope = |prefix: &str| {
        rank::containing_root(prefix, &archive_roots).is_some_and(|root| rank::is_archive_scope(prefix, &root))
    };
    let in_prefixes: Vec<String> = filters
        .and_then(|f| f.get("inPrefixes"))
        .and_then(|v| v.as_array())
        .map(|l| l.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let scoped_to_archive = path_prefix.is_some_and(|p| !p.is_empty() && in_archive_scope(p))
        || (!in_prefixes.is_empty() && in_prefixes.iter().all(|p| in_archive_scope(p)));
    let qp = rank::artifact_preference(query);
    let pref = Preference { history: qp.history || opts.history || scoped_to_archive, ..qp };
    let doc_status_of = |r: &Cand| -> Option<String> {
        if rank::is_doc_status(r.doc_status.as_deref()) {
            return r.doc_status.clone();
        }
        let path = r.path();
        let root = rank::containing_root(path, &archive_roots)?;
        (rank::is_doc_or_data(r.role.as_deref(), path) && rank::has_archive_segment(path, &root))
            .then(|| "archived".to_string())
    };
    let symbol_query = rank::as_symbol_query(query);

    timings.encode_ms = encode_ms;
    if enc.colbert_dim != COLBERT_DIM {
        return Err(anyhow!("Query ColBERT dim ({}) != Config ({COLBERT_DIM})", enc.colbert_dim));
    }

    let where_clause = rank::build_where_clause(path_prefix, filters);
    let pre_k = env_pos_int("GMAX_PRE_K", (final_limit * 5.0).max(500.0) as usize);
    let pagerank_enabled = std::env::var("GMAX_PAGERANK").as_deref() == Ok("1") && path_prefix.is_some();
    let seeds = &opts.seeds;
    let need_defined = pagerank_enabled || symbol_query.is_some() || !seeds.symbols.is_empty();
    let mut light: Vec<&str> = vec![
        "id",
        "_rowid",
        "path",
        "hash",
        "chunk_index",
        "start_line",
        "end_line",
        "is_anchor",
        "chunk_type",
        "role",
        "complexity",
        "is_exported",
        "content",
        "parent_symbol",
        "referenced_symbols",
    ];
    if store.has_doc_status {
        light.push("doc_status");
    }
    if need_defined {
        light.push("defined_symbols");
    }
    let vector_cols = lightweight_projection(&[light.as_slice(), &["_distance"]].concat());
    let fts_cols = lightweight_projection(&[light.as_slice(), &["_score"]].concat());

    let mut vq = store
        .table
        .query()
        .nearest_to(enc.dense.clone())?
        .column("vector")
        .bypass_vector_index()
        .with_row_id()
        .select(Select::dynamic(&vector_cols))
        .limit(pre_k);
    if let Some(w) = &where_clause {
        vq = vq.only_if(w);
    }
    let mut fts_available = store.fts_available;
    let fq = fts_available.then(|| {
        let mut fq = store
            .table
            .query()
            .full_text_search(FullTextSearchQuery::new(query.to_string()))
            .with_row_id()
            .select(Select::dynamic(&fts_cols));
        if let Some(w) = &where_clause {
            fq = fq.only_if(w);
        }
        fq
    });
    let vector_stage = async move {
        let t = std::time::Instant::now();
        let r = collect(&vq).await.map(|b| rows(&b));
        (r, t.elapsed().as_millis())
    };
    let fts_stage = fq.map(|fq| async move {
        let t = std::time::Instant::now();
        let r = settled_fts(&fq, pre_k).await;
        (r, t.elapsed().as_millis())
    });
    // Node runs the vector search, then the full-text search; they are
    // independent reads, so both run at once and their answers are the same.
    let vector_task = tokio::spawn(vector_stage);
    let fts_task = fts_stage.map(tokio::spawn);
    let vector_out = vector_task.await?;
    let fts_out = match fts_task {
        Some(h) => Some(h.await?),
        None => None,
    };
    // As LanceDB's Node binding words a failed query (a vector of another width).
    let mut vector_results = vector_out.0.map_err(|e| match e.downcast_ref::<lancedb::Error>() {
        Some(l) => anyhow!("Failed to execute query stream: GenericFailure, {l}"),
        None => e,
    })?;
    timings.vector_ms = vector_out.1;
    let mut fts_results: Vec<Cand> = Vec::new();
    let mut fts_failed = false;
    if let Some((r, ms)) = fts_out {
        match r {
            Ok(v) => {
                fts_results = v;
                timings.fts_ms = ms;
            }
            Err(_) => {
                fts_failed = true;
                fts_available = false;
            }
        }
    }
    let mut visibility = crate::walk::private::ReadVisibility::default();
    vector_results.retain(|r| visibility.allows(r.path()));
    fts_results.retain(|r| visibility.allows(r.path()));

    let debug_stages = opts.debug_stages.then(|| {
        let list = |v: &[Cand]| -> Value {
            json!(v.iter().map(|c| json!([c.key(), c.stage_score.map(num)])).collect::<Vec<_>>())
        };
        json!({"vector": list(&vector_results), "fts": list(&fts_results)})
    });

    // Reciprocal rank fusion, vector first.
    let mut scores: HashMap<String, f64> = HashMap::new();
    let mut doc_map: HashMap<String, Cand> = HashMap::new();
    // Best 1-indexed retriever rank per candidate, the seeding gate; only
    // tracked while seeding is active.
    let mut best_rank: HashMap<String, usize> = HashMap::new();
    let mut note_rank = |key: &str, rank_i: usize| {
        if seeds.active && best_rank.get(key).is_none_or(|&prev| rank_i + 1 < prev) {
            best_rank.insert(key.to_string(), rank_i + 1);
        }
    };
    for (rank_i, doc) in vector_results.iter().enumerate() {
        let key = doc.key();
        doc_map.insert(key.clone(), doc.clone());
        note_rank(&key, rank_i);
        *scores.entry(key).or_insert(0.0) += 1.0 / (RRF_K + rank_i as f64 + 1.0);
    }
    for (rank_i, doc) in fts_results.iter().enumerate() {
        let key = doc.key();
        doc_map.entry(key.clone()).or_insert_with(|| doc.clone());
        note_rank(&key, rank_i);
        *scores.entry(key).or_insert(0.0) += 1.0 / (RRF_K + rank_i as f64 + 1.0);
    }
    let mut entries: Vec<(&String, &f64)> = scores.iter().collect();
    entries.sort_by(|a, b| b.1.partial_cmp(a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| by_key(a.0, b.0)));
    let mut fused: Vec<Cand> = entries.iter().filter_map(|(k, _)| doc_map.get(*k).cloned()).collect();
    drop(doc_map);
    if let Some(d) = diag.as_mut() {
        d.capture("vector", &vector_results);
        d.capture("fts", &fts_results);
        d.capture("rrf", &fused);
    }
    let dense_head: Vec<Cand> = vector_results.iter().take(3).cloned().collect();
    drop(vector_results);
    drop(fts_results);

    // Seeding: lift the fusion score of seed matches in the head of the pool,
    // gated by each candidate's best retriever rank, then re-sort by score
    // alone (a stable sort, no id tie-break, as Node's).
    if seeds.active {
        const SEED_WINDOW: usize = 200;
        let params = crate::seed::seed_params_from_env();
        let mut boosted = false;
        for doc in fused.iter().take(SEED_WINDOW) {
            let (def, refd) = crate::seed::matches_seed_symbol(
                seeds,
                doc.defined(),
                doc.referenced_symbols.as_deref().unwrap_or(&[]),
            );
            let m = crate::seed::SeedMatch {
                file: crate::seed::matches_seed_file(seeds, doc.path()),
                symbol_def: def,
                symbol_ref: refd && !def,
            };
            let key = doc.key();
            let rank = best_rank.get(&key).map(|&r| r as f64).unwrap_or(f64::INFINITY);
            let bonus = crate::seed::seed_boost(m, rank, &params);
            if bonus > 0.0 {
                *scores.entry(key).or_insert(0.0) += bonus;
                boosted = true;
            }
        }
        if boosted {
            let score = |d: &Cand| scores.get(&d.key()).copied().unwrap_or(0.0);
            fused.sort_by(|a, b| score(b).partial_cmp(&score(a)).unwrap_or(std::cmp::Ordering::Equal));
        }
    }

    // Candidate-concentration gate: only ever turns rerank on.
    let env_conc = rank::env_float("GMAX_CONCENTRATION_THRESHOLD");
    let threshold = if env_conc.is_finite() && env_conc > 0.0 { env_conc } else { 0.7 };
    if !do_rerank {
        let window: Vec<&Cand> = fused.iter().take(10).collect();
        if !window.is_empty() && threshold <= 1.0 {
            let mut buckets: HashMap<&str, usize> = HashMap::new();
            for doc in &window {
                *buckets.entry(doc.path()).or_insert(0) += 1;
            }
            let max_bucket = buckets.values().copied().max().unwrap_or(0);
            let share = max_bucket as f64 / window.len() as f64;
            gate_evaluated = true;
            gate_share = Some(share);
            if share >= threshold {
                do_rerank = true;
                gate_activated = true;
            }
        }
    }
    if let Some(d) = diag.as_mut() {
        d.capture("fusion", &fused);
    }

    let stage1_k = env_pos_int("GMAX_STAGE1_K", 200);
    let top_candidates: Vec<Cand> = fused.iter().take(stage1_k).cloned().collect();
    if let Some(d) = diag.as_mut() {
        d.capture("stage1", &top_candidates);
    }
    let stage2_k = env_pos_int("GMAX_STAGE2_K", 40);
    let rerank_top = env_pos_int("GMAX_RERANK_TOP", 20);
    let env_blend = rank::env_float("GMAX_RERANK_BLEND");
    let fused_weight = if env_blend.is_finite() && env_blend >= 0.0 { env_blend } else { 0.5 };
    // `slice(0, max(STAGE2_K, finalLimit))`: a fraction keeps its floor.
    let stage2_keep = (stage2_k as f64).max(final_limit) as usize;
    let stage2: Vec<Cand> = top_candidates.iter().take(stage2_keep).cloned().collect();
    if let Some(d) = diag.as_mut() {
        d.capture("pooled", &stage2);
    }
    let settings = |extra: Option<(usize, f64)>| {
        let mut s = json!({
            "finalLimit": num(final_limit),
            "preK": pre_k,
            "rrfK": 60,
            "stage1K": stage1_k,
            "stage2K": stage2_k,
            "rerankTop": rerank_top,
            "fusedWeight": num(fused_weight),
            "pagerankEnabled": pagerank_enabled,
            "seedsActive": seeds.active,
            "symbolQuery": symbol_query,
            "testArtifactRequested": pref.tests,
            "documentationRequested": pref.documentation,
            "historyRequested": pref.history,
        });
        if let Some((mpf, def_boost)) = extra {
            s["maxPerFile"] = json!(mpf);
            s["definitionBoost"] = num(def_boost);
        }
        s
    };
    let mut warnings: Vec<String> = Vec::new();
    if !fts_available || fts_failed {
        let reason = if fts_failed {
            "the full-text query failed"
        } else if store.fts_index_missing {
            "no full-text index exists"
        } else {
            "the full-text index could not be used"
        };
        let recovery = if store.fts_index_missing && !fts_failed {
            "Recovery: the store owner can build only the missing index with an explicitly authorized `gmax repair --fts` after indexing completes."
        } else {
            "Check `gmax status --json`; have the store owner inspect the full-text failure before any repair. `gmax repair --fts` only builds a missing index; it does not replace an existing one."
        };
        warnings.push(format!(
            "Full-text search unavailable — {reason}; results use vector retrieval only. {recovery}"
        ));
    }
    let gate_json = |rerank_invoked: bool| {
        json!({
            "requestedRerank": requested_rerank,
            "threshold": num(threshold),
            "evaluated": gate_evaluated,
            "share": gate_share.map(num),
            "activated": gate_activated,
            "rerankInvoked": rerank_invoked,
        })
    };
    let fts_json = json!({"available": fts_available, "searchFailed": fts_failed});
    if stage2.is_empty() {
        timings.total_ms = t0.elapsed().as_millis();
        return Ok(SearchResponse {
            data: vec![],
            warnings,
            diagnostics: diag.as_ref().map(|d| d.finish(settings(None), gate_json(false), fts_json.clone())),
            debug_stages,
            timings,
        });
    }
    let max_per_file = opts.max_per_file.unwrap_or_else(|| env_pos_int("GMAX_MAX_PER_FILE", 3));

    let mut display: Vec<Cand> = stage2.clone();
    let mut rerank_cands: Vec<Cand> = stage2.iter().take(rerank_top).cloned().collect();
    if let Some(sym) = symbol_query.as_deref().filter(|_| !rerank_cands.is_empty()) {
        let mut present: HashSet<String> = rerank_cands.iter().filter_map(|d| d.id.clone()).collect();
        let mut display_present: HashSet<String> = display.iter().filter_map(|d| d.id.clone()).collect();
        let mut injected = 0;
        for d in &top_candidates {
            if injected >= 5 {
                break;
            }
            let Some(id) = d.id.clone().filter(|s| !s.is_empty()) else { continue };
            if present.contains(&id) {
                continue;
            }
            if d.defined().iter().any(|s| s == sym) {
                rerank_cands.push(d.clone());
                present.insert(id.clone());
                if display_present.insert(id) {
                    display.push(d.clone());
                }
                injected += 1;
            }
        }
    }
    if let Some(d) = diag.as_mut() {
        d.capture("rerank", &rerank_cands);
    }

    let tr = std::time::Instant::now();
    let mut rerank_scores: HashMap<String, f64> = HashMap::new();
    if do_rerank && !rerank_cands.is_empty() {
        let extra = read_rows(store, &rerank_cands, &["id", "colbert", "colbert_scale"]).await?;
        let by_id: HashMap<String, Cand> = extra.into_iter().filter_map(|c| c.id.clone().map(|id| (id, c))).collect();
        for doc in rerank_cands.iter_mut() {
            if let Some(e) = doc.id.as_ref().and_then(|id| by_id.get(id)) {
                doc.colbert = e.colbert.clone();
                doc.colbert_scale = e.colbert_scale;
            }
        }
        let label = if requested_rerank { "Requested" } else { "Automatic" };
        if enc.colbert.is_empty() {
            warnings.push(format!("{label} reranking has no query token embeddings — it contributes no token-match scores. Check `gmax config` and have the operator restore the configured query embedding backend."));
        } else if rerank_cands.iter().all(|d| d.colbert.as_ref().is_none_or(|c| c.is_empty())) {
            warnings.push(format!("{label} reranking has no stored candidate token embeddings — it contributes no token-match scores. Check `gmax status --json` and `gmax config`; have the store owner resolve index/model compatibility before planning any reindexing."));
        }
        rerank_invoked = true;
        for doc in &rerank_cands {
            let s = maxsim(
                &enc.colbert,
                doc.colbert.as_deref().unwrap_or(&[]),
                doc.colbert_scale.unwrap_or(1.0),
                enc.colbert_dim,
            );
            rerank_scores.insert(doc.key(), s);
        }
    }
    timings.rerank_ms = tr.elapsed().as_millis();

    let env_def = rank::env_float("GMAX_DEF_BOOST");
    let def_boost = if env_def.is_finite() && env_def >= 1.0 { env_def } else { 5.0 };

    let mut passage: HashMap<String, f64> = HashMap::new();
    if symbol_query.is_none() && !requested_rerank && !seeds.active && !pref.tests && !pref.history {
        if pref.documentation {
            let admitted: HashSet<Option<String>> = display.iter().map(|d| d.id.clone()).collect();
            for doc in fused.iter().take(10) {
                let Some(id) = doc.id.clone().filter(|s| !s.is_empty()) else { continue };
                if !admitted.contains(&Some(id.clone()))
                    || doc.is_anchor == Some(true)
                    || !rank::is_markdown_file(doc.path())
                    || doc_status_of(doc).is_some()
                {
                    continue;
                }
                passage.insert(id, 2.0);
                if passage.len() == 2 {
                    break;
                }
            }
        } else if let Some(body) = dense_head.iter().find(|doc| {
            doc.is_anchor != Some(true)
                && !rank::is_doc_or_data(doc.role.as_deref(), doc.path())
                && !rank::is_test_path(doc.path())
                && doc.end() > doc.start()
                && matches!(doc.chunk_type.as_deref(), Some("function" | "method"))
        }) {
            if let Some(id) = body.id.clone().filter(|s| !s.is_empty()) {
                passage.insert(id, 1.5);
            }
        }
    }
    drop(fused);

    let mut scored: Vec<Scored> = display
        .iter()
        .enumerate()
        .map(|(idx, doc)| {
            let key = doc.key();
            let fused_score = scores.get(&key).copied().unwrap_or(0.0);
            let base = rerank_scores.get(&key).copied().unwrap_or(if fused_score != 0.0 {
                fused_score
            } else {
                1.0 / (idx as f64 + 1.0)
            });
            let blended = base + fused_weight * fused_score;
            let st = structure_boost(doc, blended, intent, &pref, doc_status_of(doc).as_deref());
            let mut boosted = st.score * passage.get(&key).copied().unwrap_or(1.0);
            if let Some(sym) = symbol_query.as_deref() {
                if doc.defined().iter().any(|s| s == sym) {
                    boosted *= def_boost;
                }
            }
            Scored {
                rec: doc.clone(),
                score: boosted,
                breakdown: opts.explain.then(|| {
                    (base, fused_score, if blended > 0.0 { boosted / blended } else { 1.0 }, st.archive)
                }),
            }
        })
        .collect();
    if let Some(prefix) = path_prefix.filter(|_| pagerank_enabled) {
        match crate::pagerank::load_or_compute(store, prefix).await {
            Ok(pr) if pr.max > 0.0 => {
                let env_weight = rank::env_float("GMAX_PR_WEIGHT");
                let weight = if env_weight.is_finite() && env_weight >= 0.0 { env_weight } else { 0.05 };
                for item in scored.iter_mut() {
                    item.score += weight * crate::pagerank::boost_for_symbols(item.rec.defined(), &pr.scores, pr.max);
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("[gmaxd] PageRank tiebreaker failed: {e:#}"),
        }
    }
    scored.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    if let Some(d) = diag.as_mut() {
        d.capture("scored", scored.iter().map(|s| &s.rec));
    }
    let unique = dedup(scored);
    if let Some(d) = diag.as_mut() {
        d.capture("dedup", unique.iter().map(|s| &s.rec));
    }
    let mut seen_files: HashMap<String, usize> = HashMap::new();
    let mut diversified: Vec<Scored> = Vec::new();
    for item in unique {
        let path = item.rec.path().to_string();
        let count = seen_files.get(&path).copied().unwrap_or(0);
        if count < max_per_file {
            seen_files.insert(path, count + 1);
            diversified.push(item);
        } else if let Some(d) = diag.as_mut() {
            d.file_limited.insert(item.rec.key());
        }
        if diversified.len() as f64 >= final_limit {
            break;
        }
    }
    if let Some(d) = diag.as_mut() {
        d.capture("final", diversified.iter().map(|s| &s.rec));
    }

    let recs: Vec<Cand> = diversified.iter().map(|s| s.rec.clone()).collect();
    let shown = read_rows(
        store,
        &recs,
        &["id", "content", "defined_symbols", "parent_symbol", "imports", "exports", "summary", "file_skeleton"],
    )
    .await?;
    let by_id: HashMap<String, Display> =
        shown.into_iter().filter_map(|c| Some((c.id.clone()?, c.display.clone()?))).collect();
    for item in diversified.iter_mut() {
        if let Some(d) = item.rec.id.as_ref().and_then(|id| by_id.get(id)) {
            item.rec.display = Some(d.clone());
        }
    }
    let max_score = diversified.first().map(|s| s.score).unwrap_or(1.0);
    let data: Vec<Value> = diversified
        .iter()
        .map(|s| to_chunk(&s.rec, s.score, max_score, doc_status_of(&s.rec), s.breakdown))
        .collect();
    timings.total_ms = t0.elapsed().as_millis();
    Ok(SearchResponse {
        data,
        warnings,
        diagnostics: diag
            .as_ref()
            .map(|d| d.finish(settings(Some((max_per_file, def_boost))), gate_json(rerank_invoked), fts_json)),
        debug_stages,
        timings,
    })
}

/// `readCandidateRows`: the named columns of the given candidates by row id.
async fn read_rows(store: &Store, cands: &[Cand], columns: &[&str]) -> Result<Vec<Cand>> {
    let selected: Vec<&Cand> = cands.iter().filter(|c| c.id.as_deref().is_some_and(|s| !s.is_empty())).collect();
    if selected.is_empty() {
        return Ok(vec![]);
    }
    let ids = selected
        .iter()
        .map(|c| c.rowid.ok_or_else(|| anyhow!("Search candidate has no valid Lance row ID")))
        .collect::<Result<Vec<u64>>>()?;
    let q = store.table.take_row_ids(ids).select(Select::columns(columns));
    Ok(rows(&collect(&q).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_full_text_cut_waits_for_its_tie_to_end() {
        let c = |id: &str, score: f64| Cand { id: Some(id.into()), stage_score: Some(score), ..Default::default() };
        let mut v = vec![c("d", 2.0), c("b", 1.0), c("a", 3.0), c("c", 1.0)];
        v.sort_by(fts_order);
        assert_eq!(v.iter().map(|x| x.id.clone().unwrap()).collect::<Vec<_>>(), ["a", "d", "b", "c"]);
        // limit 3, 4 fetched: the tie at the cut (1.0) reaches the end of the fetch.
        assert!(!cut_settled(&v, 3, 4));
        assert!(cut_settled(&v, 2, 4));
        assert!(cut_settled(&v[..3], 2, 4));
        assert!(cut_settled(&v, 3, 24));
    }

    #[test]
    fn js_numbers() {
        assert_eq!(num(1.0).to_string(), "1");
        assert_eq!(num(0.5).to_string(), "0.5");
    }

    #[test]
    fn maxsim_sums_best_dots() {
        let q = vec![vec![1.0f32, 0.0], vec![0.0, 1.0]];
        let doc = [127i8, 0, 0, 127];
        assert!((maxsim(&q, &doc, 1.0, 2) - 2.0).abs() < 1e-6);
    }
}
