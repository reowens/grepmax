//! Reads stored rows from a Lance 15 `chunks` table, read-only.

use anyhow::{Context, Result, anyhow};
use arrow_array::{
    Array, BooleanArray, Float32Array, Int32Array, ListArray, RecordBatch, StringArray,
};
use futures::TryStreamExt;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct StoredRow {
    pub hash: String,
    pub content: String,
    pub start_line: i64,
    pub end_line: i64,
    pub chunk_index: Option<i64>,
    pub is_anchor: bool,
    pub chunk_type: String,
    pub complexity: Option<f64>,
    pub is_exported: bool,
    pub defined_symbols: Vec<String>,
    pub referenced_symbols: Vec<String>,
    pub type_referenced_symbols: Vec<String>,
    pub member_referenced_symbols: Vec<String>,
    pub role: String,
    pub parent_symbol: String,
    pub doc_token_ids: Option<Vec<i64>>,
}

const COLUMNS: [&str; 17] = [
    "path",
    "hash",
    "content",
    "start_line",
    "end_line",
    "chunk_index",
    "is_anchor",
    "chunk_type",
    "complexity",
    "is_exported",
    "defined_symbols",
    "referenced_symbols",
    "type_referenced_symbols",
    "member_referenced_symbols",
    "role",
    "parent_symbol",
    "doc_token_ids",
];

fn col<'a, T: 'static>(b: &'a RecordBatch, name: &str) -> Result<&'a T> {
    b.column_by_name(name)
        .with_context(|| format!("missing column {name}"))?
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| anyhow!("unexpected type for {name}"))
}

fn s(a: &StringArray, i: usize) -> String {
    if a.is_null(i) { String::new() } else { a.value(i).to_string() }
}

fn strings(a: &ListArray, i: usize) -> Vec<String> {
    if a.is_null(i) {
        return Vec::new();
    }
    let v = a.value(i);
    let v = v.as_any().downcast_ref::<StringArray>().unwrap();
    (0..v.len()).map(|j| s(v, j)).collect()
}

/// Distinct (path, hashes) for paths matching a SQL LIKE pattern.
pub async fn find_paths(store: &str, like: &str) -> Result<BTreeMap<String, Vec<String>>> {
    let ds = lance::Dataset::open(store).await?;
    let mut scanner = ds.scan();
    scanner.filter(&format!("path LIKE '{}'", like.replace('\'', "''")))?;
    scanner.project(&["path", "hash"])?;
    let mut stream = scanner.try_into_stream().await?;
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    while let Some(b) = stream.try_next().await? {
        let path = col::<StringArray>(&b, "path")?;
        let hash = col::<StringArray>(&b, "hash")?;
        for i in 0..b.num_rows() {
            let h = out.entry(s(path, i)).or_default();
            let v = s(hash, i);
            if !h.contains(&v) {
                h.push(v);
            }
        }
    }
    Ok(out)
}

/// Rows per path, in stored chunk_index order.
pub async fn read_rows(store: &str, paths: &[String]) -> Result<(u64, BTreeMap<String, Vec<StoredRow>>)> {
    let ds = lance::Dataset::open(store).await?;
    let version = ds.version().version;
    let list = paths
        .iter()
        .map(|p| format!("'{}'", p.replace('\'', "''")))
        .collect::<Vec<_>>()
        .join(", ");
    let mut scanner = ds.scan();
    scanner.filter(&format!("path IN ({list})"))?;
    scanner.project(&COLUMNS)?;
    let mut stream = scanner.try_into_stream().await?;
    let mut out: BTreeMap<String, Vec<StoredRow>> = BTreeMap::new();
    while let Some(b) = stream.try_next().await? {
        let path = col::<StringArray>(&b, "path")?;
        let hash = col::<StringArray>(&b, "hash")?;
        let content = col::<StringArray>(&b, "content")?;
        let start = col::<Int32Array>(&b, "start_line")?;
        let end = col::<Int32Array>(&b, "end_line")?;
        let idx = col::<Int32Array>(&b, "chunk_index")?;
        let anchor = col::<BooleanArray>(&b, "is_anchor")?;
        let ctype = col::<StringArray>(&b, "chunk_type")?;
        let complexity = col::<Float32Array>(&b, "complexity")?;
        let exported = col::<BooleanArray>(&b, "is_exported")?;
        let defined = col::<ListArray>(&b, "defined_symbols")?;
        let referenced = col::<ListArray>(&b, "referenced_symbols")?;
        let type_ref = col::<ListArray>(&b, "type_referenced_symbols")?;
        let member_ref = col::<ListArray>(&b, "member_referenced_symbols")?;
        let role = col::<StringArray>(&b, "role")?;
        let parent = col::<StringArray>(&b, "parent_symbol")?;
        let tokens = col::<ListArray>(&b, "doc_token_ids")?;
        for i in 0..b.num_rows() {
            let doc_token_ids = if tokens.is_null(i) {
                None
            } else {
                let v = tokens.value(i);
                let v = v.as_any().downcast_ref::<Int32Array>().unwrap();
                Some((0..v.len()).map(|j| v.value(j) as i64).collect())
            };
            out.entry(s(path, i)).or_default().push(StoredRow {
                hash: s(hash, i),
                content: s(content, i),
                start_line: start.value(i) as i64,
                end_line: end.value(i) as i64,
                chunk_index: (!idx.is_null(i)).then(|| idx.value(i) as i64),
                is_anchor: !anchor.is_null(i) && anchor.value(i),
                chunk_type: s(ctype, i),
                complexity: (!complexity.is_null(i)).then(|| complexity.value(i) as f64),
                is_exported: !exported.is_null(i) && exported.value(i),
                defined_symbols: strings(defined, i),
                referenced_symbols: strings(referenced, i),
                type_referenced_symbols: strings(type_ref, i),
                member_referenced_symbols: strings(member_ref, i),
                role: s(role, i),
                parent_symbol: s(parent, i),
                doc_token_ids,
            });
        }
    }
    for rows in out.values_mut() {
        rows.sort_by_key(|r| (r.chunk_index.unwrap_or(i64::MIN), r.start_line));
    }
    Ok((version, out))
}
