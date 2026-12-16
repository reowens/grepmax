//! Row keeping (`src/lib/index/kept-rows.ts`, step B), embedding reuse
//! (`embedding-reuse.ts`, `applyReusedEmbeddings` in `batch-processor.ts`) and
//! the records `prepareChunks` makes (`prepared-chunks.ts`): a new row equal to
//! a stored row in every column but `id`, `hash`, the embedding columns and
//! its position stays in place, patched when only `start_line`, `end_line` or
//! `chunk_index` moved.

use super::table::WriteTable;
use crate::chunk::chunker::PreparedRow;
use crate::embed::DocEmbedding;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The embedding columns of a record. A reused record holds them empty
/// until `apply_reused_embeddings` fills them from the stored row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Embedding {
    pub vector: Vec<f32>,
    pub colbert: Vec<u8>,
    pub colbert_scale: f64,
    pub pooled_colbert_48d: Option<Vec<f32>>,
    pub doc_token_ids: Option<Vec<i32>>,
}

impl From<DocEmbedding> for Embedding {
    fn from(e: DocEmbedding) -> Self {
        Self {
            vector: e.vector,
            colbert: e.colbert.into_iter().map(|b| b as u8).collect(),
            colbert_scale: e.colbert_scale,
            pooled_colbert_48d: Some(e.pooled_colbert_48d),
            doc_token_ids: Some(e.doc_token_ids.into_iter().map(|v| v as i32).collect()),
        }
    }
}

/// A `VectorRecord` as the worker hands it to the batch processor.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub id: String,
    pub path: String,
    pub hash: String,
    pub row: PreparedRow,
    pub embedding: Embedding,
}

/// `prepareChunks` from the chunker's rows: each record gets a fresh
/// `uuidv4()` id.
pub fn prepare_records(path: &str, hash: &str, rows: Vec<PreparedRow>) -> Vec<Record> {
    rows.into_iter()
        .map(|row| Record {
            id: uuid::Uuid::new_v4().to_string(),
            path: path.to_string(),
            hash: hash.to_string(),
            row,
            embedding: Embedding { colbert_scale: 1.0, ..Default::default() },
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowPosition {
    pub start_line: i64,
    pub end_line: i64,
    pub chunk_index: Option<i64>,
}

impl RowPosition {
    pub fn of(r: &PreparedRow) -> Self {
        Self { start_line: r.start_line, end_line: r.end_line, chunk_index: Some(r.chunk_index) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoredRow {
    pub id: String,
    pub key: String,
    pub position: RowPosition,
}

/// One file's stored rows as read before it is rewritten.
#[derive(Debug, Default)]
pub struct StoredFileRows {
    /// Keyed by `embeddingReuseKey(content)`; identical texts share an entry
    /// (the last row read wins, as `Map.set` does).
    pub embeddings: HashMap<String, Embedding>,
    pub rows: Vec<StoredRow>,
}

/// `KEPT_ROW_COLUMNS` as `keptRowFields` folds them: null text is "", a
/// null list is [], a null flag is false, `complexity` is a Float32.
#[derive(Debug, Clone, PartialEq)]
pub struct KeptFields {
    pub path: String,
    pub content: String,
    pub is_anchor: bool,
    pub chunk_type: String,
    pub complexity: Option<f32>,
    pub is_exported: bool,
    pub defined_symbols: Vec<String>,
    pub referenced_symbols: Vec<String>,
    pub type_referenced_symbols: Vec<String>,
    pub member_referenced_symbols: Vec<String>,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
    pub role: String,
    pub parent_symbol: String,
    pub file_skeleton: String,
    pub doc_status: Option<String>,
}

impl KeptFields {
    /// `keptRowFields(record)` for a record before insert.
    pub fn of(r: &Record) -> Self {
        let p = &r.row;
        Self {
            path: r.path.clone(),
            content: p.content.clone(),
            is_anchor: p.is_anchor,
            chunk_type: p.chunk_type.clone(),
            complexity: p.complexity.map(|c| c as f32),
            is_exported: p.is_exported,
            defined_symbols: p.defined_symbols.clone(),
            referenced_symbols: p.referenced_symbols.clone(),
            type_referenced_symbols: p.type_referenced_symbols.clone(),
            member_referenced_symbols: p.member_referenced_symbols.clone(),
            imports: p.imports.clone(),
            exports: p.exports.clone(),
            role: p.role.clone(),
            parent_symbol: p.parent_symbol.clone(),
            file_skeleton: p.file_skeleton.clone(),
            doc_status: p.doc_status.clone(),
        }
    }
}

/// A JS number for `JSON.stringify`: integral values print without a
/// fraction, as Node prints them.
fn js_number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        json!(v as i64)
    } else {
        serde_json::Number::from_f64(v).map(Value::Number).unwrap_or(Value::Null)
    }
}

/// `keptRowKey`: SHA-256 of the kept fields as `JSON.stringify` writes them,
/// in `KEPT_ROW_COLUMNS` order.
pub fn kept_row_key_of(f: &KeptFields) -> String {
    let v = json!({
        "path": f.path,
        "content": f.content,
        "is_anchor": f.is_anchor,
        "chunk_type": f.chunk_type,
        "complexity": f.complexity.map(|c| js_number(c as f64)),
        "is_exported": f.is_exported,
        "defined_symbols": f.defined_symbols,
        "referenced_symbols": f.referenced_symbols,
        "type_referenced_symbols": f.type_referenced_symbols,
        "member_referenced_symbols": f.member_referenced_symbols,
        "imports": f.imports,
        "exports": f.exports,
        "role": f.role,
        "parent_symbol": f.parent_symbol,
        "file_skeleton": f.file_skeleton,
        "doc_status": f.doc_status,
    });
    crate::chunk::sha256_hex(v.to_string().as_bytes())
}

pub fn kept_row_key(r: &Record) -> String {
    kept_row_key_of(&KeptFields::of(r))
}

/// `records` are inserted; `kept_ids` stay as stored; `patches` stay with
/// new positions, or are written as new rows when the store cannot patch.
#[derive(Debug, Default, PartialEq)]
pub struct RowWrite {
    pub records: Vec<Record>,
    pub kept_ids: Vec<String>,
    /// The stored row's id and the record it now stands for.
    pub patches: Vec<(String, Record)>,
}

/// `keepStoredRows`: only a record whose embedding was reused can keep a
/// stored row. Stored rows sharing a key pair with records in order
/// (ascending `chunk_index`, null as -1, then `start_line`, against file
/// order); each stored row matches at most 1 record.
pub fn keep_stored_rows(records: Vec<Record>, reused_indexes: &[usize], stored: Option<&[StoredRow]>) -> RowWrite {
    let stored = stored.unwrap_or(&[]);
    if stored.is_empty() || reused_indexes.is_empty() {
        return RowWrite { records, ..Default::default() };
    }
    let mut by_key: HashMap<&str, std::collections::VecDeque<&StoredRow>> = HashMap::new();
    for row in stored {
        by_key.entry(row.key.as_str()).or_default().push_back(row);
    }
    let order = |p: &RowPosition| p.chunk_index.unwrap_or(-1);
    for rows in by_key.values_mut() {
        rows.make_contiguous()
            .sort_by(|a, b| order(&a.position).cmp(&order(&b.position)).then(a.position.start_line.cmp(&b.position.start_line)));
    }
    let reused: std::collections::HashSet<usize> = reused_indexes.iter().copied().collect();
    let mut write = RowWrite::default();
    for (index, record) in records.into_iter().enumerate() {
        let row = if reused.contains(&index) {
            let key = kept_row_key(&record);
            by_key.get_mut(key.as_str()).and_then(|rows| rows.pop_front())
        } else {
            None
        };
        match row {
            None => write.records.push(record),
            Some(row) if row.position == RowPosition::of(&record.row) => write.kept_ids.push(row.id.clone()),
            Some(row) => write.patches.push((row.id.clone(), record)),
        }
    }
    write
}

/// What `write_rows` did, for the replay's counts.
#[derive(Debug, Default, PartialEq)]
pub struct WriteOutcome {
    pub patched: bool,
    pub inserted: usize,
}

/// `writeRows`: patch, then insert, then delete every other row of
/// `deletes`. Kept, patched and inserted ids are spared by the delete. When
/// the store cannot patch, the moved records are inserted as new rows and
/// their stored rows deleted with the rest.
pub async fn write_rows(db: &WriteTable, rows: RowWrite, deletes: &[String]) -> Result<WriteOutcome> {
    // Queued records may predate a marker or an ancestor rename.
    crate::walk::private::check_sources(rows.records.iter().chain(rows.patches.iter().map(|(_, r)| r))
        .map(|r| r.path.as_str()))?;
    let has_patches = !rows.patches.is_empty();
    let patched = if rows.patches.is_empty() {
        false
    } else {
        let positions: Vec<(String, RowPosition)> =
            rows.patches.iter().map(|(id, r)| (id.clone(), RowPosition::of(&r.row))).collect();
        let paths: Vec<_> = rows.patches.iter().map(|(_, r)| r.path.as_str()).collect();
        db.patch_row_positions(&positions, &paths).await?
    };
    let mut keep_ids: Vec<String> = Vec::new();
    let mut records = rows.records;
    let mut patched_ids = Vec::new();
    for (id, record) in rows.patches {
        if patched {
            patched_ids.push(id);
        } else {
            records.push(record);
        }
    }
    keep_ids.extend(records.iter().map(|r| r.id.clone()));
    keep_ids.extend(rows.kept_ids);
    keep_ids.extend(patched_ids);
    if has_patches {
        crate::walk::private::check_sources(records.iter().map(|r| r.path.as_str()))?;
    }
    db.insert_batch(&records).await?;
    if !deletes.is_empty() {
        if keep_ids.is_empty() {
            db.delete_paths(deletes).await?;
        } else {
            db.delete_paths_excluding_ids(deletes, &keep_ids).await?;
        }
    }
    Ok(WriteOutcome { patched, inserted: records.len() })
}

/// `applyReusedEmbeddings`: each reused record takes the stored embedding
/// of its key; a key that was not offered is an error.
pub fn apply_reused_embeddings(
    records: &mut [Record],
    reused: &[(usize, String)],
    reusable: Option<&HashMap<String, Embedding>>,
) -> Result<()> {
    for (index, key) in reused {
        let (Some(record), Some(e)) = (records.get_mut(*index), reusable.and_then(|m| m.get(key))) else {
            bail!("worker reused an embedding that was not offered (chunk {index})");
        };
        record.embedding = e.clone();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, content: &str, start_line: i64, chunk_index: i64) -> Record {
        Record {
            id: id.into(),
            path: "/repo/a.ts".into(),
            hash: "new".into(),
            row: PreparedRow {
                content: content.into(),
                start_line,
                end_line: start_line + 1,
                chunk_index,
                is_anchor: false,
                chunk_type: String::new(),
                complexity: None,
                is_exported: false,
                defined_symbols: vec![],
                referenced_symbols: vec![],
                type_referenced_symbols: vec![],
                member_referenced_symbols: vec![],
                role: String::new(),
                parent_symbol: String::new(),
                imports: vec![],
                exports: vec![],
                file_skeleton: String::new(),
                doc_status: None,
            },
            embedding: Embedding::default(),
        }
    }

    #[tokio::test]
    async fn private_source_refuses_queued_changes_before_mutation() {
        let base = std::env::temp_dir().join(format!("gmax-write-{}", uuid::Uuid::new_v4()));
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let db = WriteTable::connect(base.join("db").to_str().unwrap()).await.unwrap();
        let mut row = record("ordinary", "ordinary", 1, 0);
        row.path = src.join("file.ts").to_str().unwrap().to_owned();
        row.embedding.vector = vec![0.5; crate::embed::VECTOR_DIM];
        let write = |r| RowWrite { records: vec![r], ..Default::default() };
        write_rows(&db, write(row.clone()), &[]).await.unwrap();
        let version = db.open_existing().await.unwrap().unwrap().version().await.unwrap();
        std::fs::write(src.join(".gmax-private"), "").unwrap();
        let patches = vec![(row.id.clone(), row.clone())];
        for request in [write(row.clone()), RowWrite { patches, ..Default::default() }] {
            let result = write_rows(&db, request, std::slice::from_ref(&row.path)).await;
            assert_eq!(result.unwrap_err().to_string(), crate::walk::private::REFUSAL);
        }
        assert!(db.insert_batch(&[row]).await.is_err());
        let table = db.open_existing().await.unwrap().unwrap();
        assert_eq!(table.version().await.unwrap(), version);
        assert_eq!(table.count_rows(None).await.unwrap(), 1);
        drop(table);
        drop(db);
        std::fs::remove_dir_all(base).unwrap();
    }

    fn stored(id: &str, r: &Record) -> StoredRow {
        StoredRow { id: id.into(), key: kept_row_key(r), position: RowPosition::of(&r.row) }
    }

    // The cases of tests/kept-rows.test.ts.

    #[test]
    fn one_stored_row_per_record() {
        let s: Vec<StoredRow> = ["s1", "s2", "s3"].iter().map(|id| stored(id, &record("x", "same", 1, 0))).collect();
        let w = keep_stored_rows(vec![record("n1", "same", 1, 0), record("n2", "same", 1, 1)], &[0, 1], Some(&s));
        assert!(w.records.is_empty());
        assert_eq!(w.kept_ids.len(), 1);
        assert_eq!(w.patches.len(), 1);
        assert_ne!(w.kept_ids[0], w.patches[0].0);
    }

    #[test]
    fn nothing_kept_without_reuse() {
        let s = vec![stored("s1", &record("x", "same", 1, 0))];
        let w = keep_stored_rows(vec![record("n1", "same", 1, 0)], &[], Some(&s));
        assert_eq!(w, RowWrite { records: vec![record("n1", "same", 1, 0)], ..Default::default() });
    }

    #[test]
    fn moved_row_is_patched() {
        let s = vec![stored("s1", &record("x", "body", 4, 1))];
        let moved = record("n1", "body", 9, 3);
        let w = keep_stored_rows(vec![moved.clone()], &[0], Some(&s));
        assert_eq!(w.patches, vec![("s1".to_string(), moved)]);
        assert!(w.records.is_empty() && w.kept_ids.is_empty());
    }

    #[test]
    fn same_position_is_kept() {
        let s = vec![stored("s1", &record("x", "body", 4, 1))];
        let w = keep_stored_rows(vec![record("n1", "body", 4, 1)], &[0], Some(&s));
        assert_eq!(w, RowWrite { kept_ids: vec!["s1".into()], ..Default::default() });
    }

    #[test]
    fn changed_row_is_rewritten() {
        let s = vec![stored("s1", &record("x", "body", 4, 1))];
        let mut changed = record("n1", "body", 4, 1);
        changed.row.defined_symbols = vec!["f".into()];
        let w = keep_stored_rows(vec![changed.clone()], &[0], Some(&s));
        assert_eq!(w, RowWrite { records: vec![changed], ..Default::default() });
    }

    #[test]
    fn identical_chunks_pair_in_order() {
        let s = vec![stored("second", &record("x", "dup", 30, 3)), stored("first", &record("x", "dup", 10, 1))];
        let records = vec![record("top", "new", 1, 0), record("n1", "dup", 12, 2), record("n2", "dup", 32, 4)];
        let w = keep_stored_rows(records.clone(), &[1, 2], Some(&s));
        assert_eq!(w.records, vec![records[0].clone()]);
        let pairs: Vec<(&str, &str)> = w.patches.iter().map(|(id, r)| (id.as_str(), r.id.as_str())).collect();
        assert_eq!(pairs, vec![("first", "n1"), ("second", "n2")]);
    }

    #[test]
    fn key_matches_node() {
        // keptRowKey of these rows printed by Node (tsx, gmax f1df39e1).
        let mut r = record("n1", "body", 4, 1);
        r.row.complexity = Some(3.0);
        r.row.chunk_type = "function".into();
        r.row.defined_symbols = vec!["f".into()];
        r.row.doc_status = Some("archived".into());
        assert_eq!(kept_row_key(&r), "cb2797c34e10b12b5f7daf67387e87dda9e5df8394df6ed2590eb5a611f4ec12");
        r.row.complexity = Some(0.3);
        assert_eq!(kept_row_key(&r), "e5c8ac95018552ae2e34d948f63bd6c45762749940572b9576b0dec71e560bb8");
    }

    #[test]
    fn complexity_compares_as_float32() {
        let mut a = record("a", "body", 1, 0);
        let mut b = record("b", "body", 1, 0);
        a.row.complexity = Some(0.3);
        b.row.complexity = Some(0.3f32 as f64);
        assert_eq!(kept_row_key(&a), kept_row_key(&b));
    }
}
