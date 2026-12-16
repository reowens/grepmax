//! `src/lib/store/compact.ts` from its disk check on: `compactStore` under
//! the exclusive store lease, `rewrite` (the overwrite then append writes,
//! the 3 index builds, the shape and per-row check) and the restore of the
//! source version when a write was made and anything after it failed. The
//! CLI's refusals before the disk check are `cli/admin/compact.rs`.

use super::host;
use crate::lease::TimeoutError;
use arrow_array::cast::AsArray;
use arrow_array::{Array, RecordBatch};
use arrow_row::{RowConverter, SortField};
use arrow_schema::DataType;
use futures::TryStreamExt;
use lancedb::Table;
use lancedb::index::Index;
use lancedb::index::scalar::{BTreeIndexBuilder, FtsIndexBuilder};
use lancedb::query::ExecutableQuery;
use lancedb::table::AddDataMode;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const TABLE_NAME: &str = "chunks";
const INDEXES: [&str; 3] = ["content_idx", "path_idx", "id_idx"];
pub const MAX_FRAGMENT_BYTES: f64 = 32.0 * 1024.0 * 1024.0;
const MAX_FRAGMENT_ROWS: usize = 32_768;
const FRAGMENT_ROW_TARGET: usize = 8192;

type Fail = String;

/// The lancedb binding's wording of an error.
fn lance(e: lancedb::Error) -> Fail {
    crate::cli::out::binding_error(&e)
}

/// `signal.throwIfAborted()` on the command's AbortController.
fn aborted(abort: &AtomicBool) -> Result<(), Fail> {
    if abort.load(Ordering::SeqCst) { Err("This operation was aborted".into()) } else { Ok(()) }
}

/// `treeBytes`: every regular file under `dir`, symlinks not followed.
fn tree_bytes(dir: &Path) -> Result<u64, Fail> {
    let mut total = 0;
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            total += tree_bytes(&entry.path())?;
        } else if kind.is_file() {
            total += std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?.len();
        }
    }
    Ok(total)
}

/// `dataBytes(batch.data)`: the byte length of every buffer apache-arrow's
/// IPC reader gives each column of the batch the binding sends, which is how
/// Node sizes a row. A validity bitmap counts only when the column has nulls.
fn data_bytes(a: &dyn Array) -> u64 {
    let n = a.len() as u64;
    let validity = if a.null_count() > 0 { n.div_ceil(8) } else { 0 };
    let own = match a.data_type() {
        DataType::Utf8 => {
            let o = a.as_string::<i32>().value_offsets();
            (n + 1) * 4 + (o[o.len() - 1] - o[0]) as u64
        }
        DataType::LargeUtf8 => {
            let o = a.as_string::<i64>().value_offsets();
            (n + 1) * 8 + (o[o.len() - 1] - o[0]) as u64
        }
        DataType::Binary => {
            let o = a.as_binary::<i32>().value_offsets();
            (n + 1) * 4 + (o[o.len() - 1] - o[0]) as u64
        }
        DataType::LargeBinary => {
            let o = a.as_binary::<i64>().value_offsets();
            (n + 1) * 8 + (o[o.len() - 1] - o[0]) as u64
        }
        DataType::Boolean => n.div_ceil(8),
        DataType::List(_) => {
            let l = a.as_list::<i32>();
            let o = l.value_offsets();
            let (start, end) = (o[0] as usize, o[o.len() - 1] as usize);
            (n + 1) * 4 + data_bytes(l.values().slice(start, end - start).as_ref())
        }
        DataType::LargeList(_) => {
            let l = a.as_list::<i64>();
            let o = l.value_offsets();
            let (start, end) = (o[0] as usize, o[o.len() - 1] as usize);
            (n + 1) * 8 + data_bytes(l.values().slice(start, end - start).as_ref())
        }
        DataType::FixedSizeList(_, size) => {
            let l = a.as_fixed_size_list();
            let size = *size as usize;
            data_bytes(l.values().slice(l.offset() * size, a.len() * size).as_ref())
        }
        DataType::Struct(_) => a.as_struct().columns().iter().map(|c| data_bytes(c.as_ref())).sum(),
        DataType::Null => 0,
        other => n * other.primitive_width().unwrap_or(0) as u64,
    };
    validity + own
}

/// `rowDigests`: one id and digest per row over every column, sorted by the
/// caller. Rust's digest is over arrow-row's encoding, not Node's; only
/// equality between the source and the result is compared.
fn row_digests(converter: &RowConverter, batch: &RecordBatch, out: &mut Vec<(String, [u8; 32])>) -> Result<(), Fail> {
    let ids = batch.column_by_name("id").ok_or("Compaction requires an id column")?;
    let ids = arrow_cast_string(ids)?;
    let rows = converter.convert_columns(batch.columns()).map_err(|e| e.to_string())?;
    for (i, id) in ids.into_iter().enumerate() {
        out.push((id, Sha256::digest(rows.row(i).data()).into()));
    }
    Ok(())
}

/// The `id` column's values as `String(ids.get(row))` gives them.
fn arrow_cast_string(ids: &dyn Array) -> Result<Vec<String>, Fail> {
    let text = |v: Option<&str>| v.map_or_else(|| "null".to_string(), str::to_string);
    match ids.data_type() {
        DataType::Utf8 => Ok(ids.as_string::<i32>().iter().map(text).collect()),
        DataType::LargeUtf8 => Ok(ids.as_string::<i64>().iter().map(text).collect()),
        other => Err(format!("Compaction requires a string id column, found {other}")),
    }
}

struct Shape {
    version: u64,
    rows: usize,
    deleted_rows: usize,
    fragments: usize,
    max_fragment_rows: usize,
    bytes: u64,
}

impl Shape {
    fn json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("version".into(), json!(self.version));
        m.insert("rows".into(), json!(self.rows));
        m.insert("deletedRows".into(), json!(self.deleted_rows));
        m.insert("fragments".into(), json!(self.fragments));
        m.insert("bytes".into(), json!(self.bytes));
        m
    }
}

async fn shape(table: &Table, dir: &Path) -> Result<Shape, Fail> {
    let stats = table.stats().await.map_err(lance)?;
    Ok(Shape {
        version: table.version().await.map_err(lance)?,
        rows: stats.num_rows,
        deleted_rows: stats.num_deleted_rows.unwrap_or(0),
        fragments: stats.fragment_stats.num_fragments,
        max_fragment_rows: stats.fragment_stats.lengths.max,
        bytes: tree_bytes(dir)?,
    })
}

/// `compactStore` from the disk check: `store` is the real path the CLI
/// checked, `target_bytes` the checked fragment target and `disk_floor`
/// `DISK_CRITICAL_BYTES`. `abort` is set by SIGINT or SIGTERM.
pub async fn compact(store: &Path, target_bytes: f64, disk_floor: f64, abort: Arc<AtomicBool>) -> Result<Value, Fail> {
    let table_dir = store.join(format!("{TABLE_NAME}.lance"));
    let required = tree_bytes(&table_dir)? as f64 + disk_floor;
    let available = host::available_disk_bytes(store);
    if !available.is_some_and(|a| a as f64 >= required) {
        let free = available.map_or_else(|| "unknown".to_string(), |a| a.to_string());
        return Err(format!(
            "Compaction needs {} bytes free (the table plus the disk floor); {free} available",
            crate::cli::out::js_number(required)
        ));
    }
    let mut lease = match host::take_exclusive_lease_until(store, 1000, Some("explicit-compact"), Some(abort.clone())) {
        Ok(lease) => lease,
        Err(e) => {
            if let Some(t) = e.downcast_ref::<TimeoutError>() {
                let owners: Vec<String> =
                    t.blockers.iter().map(|b| format!("{} pid {}", b.role, crate::cli::out::js_number(b.pid))).collect();
                let owners = if owners.is_empty() { String::new() } else { format!(" ({})", owners.join(", ")) };
                return Err(format!("Store is held by a daemon or another writer{owners}; stop them before compacting"));
            }
            return Err(e.to_string());
        }
    };
    let result = lease
        .with_exclusive_use(store, async { rewrite(store, &table_dir, target_bytes, &abort).await.map_err(anyhow::Error::msg) })
        .await
        .map_err(|e| e.to_string());
    lease.release().map_err(|e| e.to_string())?;
    result
}

async fn rewrite(store: &Path, table_dir: &Path, target_bytes: f64, abort: &AtomicBool) -> Result<Value, Fail> {
    crate::storage::lance(store).map_err(|e| e.to_string())?;
    let db = lancedb::connect(&store.to_string_lossy()).execute().await.map_err(lance)?;
    let head = db.open_table(TABLE_NAME).execute().await.map_err(lance)?;
    let source = db.open_table(TABLE_NAME).execute().await.map_err(lance)?;
    let unknown: Vec<String> = head
        .list_indices()
        .await
        .map_err(lance)?
        .into_iter()
        .map(|i| i.name)
        .filter(|name| !INDEXES.contains(&name.as_str()))
        .collect();
    if !unknown.is_empty() {
        return Err(format!("Compaction rebuilds only {}; found {}", INDEXES.join(", "), unknown.join(", ")));
    }
    let before = shape(&head, table_dir).await?;
    if before.rows == 0 {
        return Err("Table has no live rows to keep".into());
    }
    source.checkout(before.version).await.map_err(lance)?;
    let schema = source.schema().await.map_err(lance)?;
    let data_dir = table_dir.join("data");
    let existing = file_names(&data_dir)?;

    let mut restore_needed = false;
    let outcome = verified_rewrite(&head, &source, &before, &schema, table_dir, &existing, target_bytes, abort, &mut restore_needed).await;
    match outcome {
        Ok(report) => Ok(report),
        Err(message) if !restore_needed => Err(message),
        Err(message) => match source.restore().await {
            Ok(()) => Err(format!("{message}; source version {} restored as head", before.version)),
            Err(e) => Err(format!("{message}; restoring source version {} also failed: {}", before.version, lance(e))),
        },
    }
}

fn file_names(dir: &Path) -> Result<HashSet<String>, Fail> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    entries.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()).map_err(|e| e.to_string())).collect()
}

#[allow(clippy::too_many_arguments)]
async fn verified_rewrite(
    head: &Table,
    source: &Table,
    before: &Shape,
    schema: &arrow_schema::SchemaRef,
    table_dir: &Path,
    existing: &HashSet<String>,
    target_bytes: f64,
    abort: &AtomicBool,
    restore_needed: &mut bool,
) -> Result<Value, Fail> {
    let started = Instant::now();
    let fields = schema.fields().iter().map(|f| SortField::new(f.data_type().clone())).collect();
    let converter = RowConverter::new(fields).map_err(|e| e.to_string())?;
    let mut source_digests = Vec::new();
    let mut pending: Vec<RecordBatch> = Vec::new();
    let (mut pending_bytes, mut pending_rows, mut fragments_written) = (0.0f64, 0usize, 0usize);
    let mut stream = source.query().execute().await.map_err(lance)?;
    loop {
        let batch = stream.try_next().await.map_err(lance)?;
        let Some(batch) = batch else { break };
        aborted(abort)?;
        if batch.num_rows() == 0 {
            continue;
        }
        row_digests(&converter, &batch, &mut source_digests)?;
        let row_bytes = batch.columns().iter().map(|c| data_bytes(c.as_ref())).sum::<u64>() as f64 / batch.num_rows() as f64;
        let step = ((target_bytes / row_bytes).floor().min(FRAGMENT_ROW_TARGET as f64) as usize).max(1);
        let mut offset = 0;
        while offset < batch.num_rows() {
            let slice = batch.slice(offset, step.min(batch.num_rows() - offset));
            let bytes = slice.num_rows() as f64 * row_bytes;
            if !pending.is_empty()
                && (pending_bytes + bytes > target_bytes || pending_rows + slice.num_rows() > FRAGMENT_ROW_TARGET)
            {
                flush(head, &mut pending, &mut fragments_written, restore_needed).await?;
                (pending_bytes, pending_rows) = (0.0, 0);
            }
            pending_bytes += bytes;
            pending_rows += slice.num_rows();
            pending.push(slice);
            offset += step;
        }
    }
    drop(stream);
    flush(head, &mut pending, &mut fragments_written, restore_needed).await?;
    let rewrite_ms = started.elapsed().as_millis();

    let index_started = Instant::now();
    let indexes = [
        ("content", "content_idx", Index::FTS(FtsIndexBuilder::default().with_position(true))),
        ("path", "path_idx", Index::BTree(BTreeIndexBuilder::default())),
        ("id", "id_idx", Index::BTree(BTreeIndexBuilder::default())),
    ];
    for (column, name, index) in indexes {
        head.create_index(&[column], index).name(name.to_string()).replace(true).execute().await.map_err(lance)?;
    }
    let index_ms = index_started.elapsed().as_millis();

    let verify_started = Instant::now();
    let after = shape(head, table_dir).await?;
    let data_dir = table_dir.join("data");
    let new_files: Vec<String> = file_names(&data_dir)?.into_iter().filter(|n| !existing.contains(n)).collect();
    let mut max_fragment_bytes = 0;
    for name in &new_files {
        max_fragment_bytes = max_fragment_bytes.max(std::fs::symlink_metadata(data_dir.join(name)).map_err(|e| e.to_string())?.len());
    }
    let mut unindexed = Map::new();
    for name in INDEXES {
        let rows = head.index_stats(name).await.map_err(lance)?.map_or(f64::NAN, |s| s.num_unindexed_rows as f64);
        unindexed.insert(name.to_string(), json!(rows));
    }
    let mut problems = Vec::new();
    if after.rows != before.rows {
        problems.push(format!("live rows {}, expected {}", after.rows, before.rows));
    }
    if after.deleted_rows != 0 {
        problems.push(format!("{} deleted rows remain", after.deleted_rows));
    }
    if after.fragments != fragments_written {
        problems.push(format!("{} fragments, expected {fragments_written}", after.fragments));
    }
    if new_files.len() != fragments_written {
        problems.push(format!("{} new data files, expected {fragments_written}", new_files.len()));
    }
    if max_fragment_bytes as f64 > MAX_FRAGMENT_BYTES {
        problems.push(format!("a data file has {max_fragment_bytes} bytes"));
    }
    if after.max_fragment_rows > MAX_FRAGMENT_ROWS {
        problems.push(format!("a fragment has {} rows", after.max_fragment_rows));
    }
    for (name, rows) in &unindexed {
        let rows = rows.as_f64().unwrap_or(f64::NAN);
        if rows != 0.0 {
            problems.push(format!("{name} leaves {} rows unindexed", crate::cli::out::js_number(rows)));
        }
    }
    if head.schema().await.map_err(lance)?.as_ref() != schema.as_ref() {
        problems.push("schema changed".into());
    }
    if problems.is_empty() {
        let mut result_digests = Vec::new();
        let mut stream = head.query().execute().await.map_err(lance)?;
        while let Some(batch) = stream.try_next().await.map_err(lance)? {
            aborted(abort)?;
            row_digests(&converter, &batch, &mut result_digests)?;
        }
        result_digests.sort();
        source_digests.sort();
        if result_digests != source_digests {
            problems.push("row ids or values differ from the source version".into());
        }
    }
    if !problems.is_empty() {
        return Err(format!("Compacted table failed verification: {}", problems.join("; ")));
    }
    let mut after_json = after.json();
    after_json.insert("maxFragmentRows".into(), json!(after.max_fragment_rows));
    after_json.insert("maxFragmentBytes".into(), json!(max_fragment_bytes));
    after_json.insert("unindexedRows".into(), Value::Object(unindexed));
    let mut report = Map::new();
    report.insert("outcome".into(), json!("compacted"));
    report.insert("store".into(), json!(store_string(table_dir)));
    report.insert("before".into(), Value::Object(before.json()));
    report.insert("after".into(), Value::Object(after_json));
    report.insert("fragmentsWritten".into(), json!(fragments_written));
    report.insert(
        "timingsMs".into(),
        json!({"rewrite": rewrite_ms as u64, "indexes": index_ms as u64, "verify": verify_started.elapsed().as_millis() as u64}),
    );
    report.insert("oldVersions".into(), json!("kept"));
    Ok(Value::Object(report))
}

fn store_string(table_dir: &Path) -> String {
    table_dir.parent().unwrap_or(table_dir).to_string_lossy().into_owned()
}

/// `flush`: the first write overwrites the table, each later one appends a
/// fragment. One write partition keeps each write to 1 fragment, as the check
/// expects; Node's binding sizes a batch read from IPC by its whole message
/// and can split one write into several fragments, which its check refuses.
async fn flush(
    head: &Table,
    pending: &mut Vec<RecordBatch>,
    fragments_written: &mut usize,
    restore_needed: &mut bool,
) -> Result<(), Fail> {
    if pending.is_empty() {
        return Ok(());
    }
    *restore_needed = true;
    let mode = if *fragments_written == 0 { AddDataMode::Overwrite } else { AddDataMode::Append };
    head.add(std::mem::take(pending)).mode(mode).write_parallelism(1).execute().await.map_err(lance)?;
    *fragments_written += 1;
    Ok(())
}
