//! The write half of `VectorDB` (`src/lib/store/vector-db.ts`): creating the
//! chunks table (schema and seed row), adding the additive columns to an
//! older table, `insertBatch`, `deletePaths`, `deletePathsExcludingIds`,
//! `deletePathsWithPrefix`, `patchRowPositions` (the
//! `mergeInsert("id").whenMatchedUpdateAll()` patch), `getStoredRows` and
//! `ensureScalarIndex` for `id_idx` and `path_idx`.
//!
//! Each write is counted as `withWriteGate` counts it, so the daemon's path
//! and id index check runs when the last one drains (`index_check`).
//!
//! Left to other parts of the daemon: the store lease, the write gate's
//! refusals and maintenance bookkeeping (`markWriteCommitted`), and the
//! disk-pressure check `insertBatch` runs first (`ensureDiskOk`).

use super::index_check;
use super::rows::{Embedding, Record, RowPosition, StoredFileRows, StoredRow, kept_row_key_of};
use crate::embed::{VECTOR_DIM, reuse_key};
use anyhow::{Context, Result, anyhow, bail};
use arrow_array::cast::AsArray;
use arrow_array::types::{Float32Type, Int32Type};
use arrow_array::{
    Array, ArrayRef, BinaryArray, BooleanArray, FixedSizeListArray, Float32Array, Float64Array, Int32Array, ListArray,
    RecordBatch, RecordBatchIterator, StringArray,
};
use arrow_schema::{DataType, Field, FieldRef, Schema, SchemaRef};
use futures::TryStreamExt;
use lancedb::Table;
use lancedb::index::Index;
use lancedb::index::scalar::BTreeIndexBuilder;
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const TABLE_NAME: &str = "chunks";
/// `CONFIG.COLBERT_DIM`.
pub const COLBERT_DIM: i32 = 48;
/// The batch size of `deletePaths` and `deletePathsExcludingIds`.
const DELETE_BATCH: usize = 500;

/// `escapeSqlString`: single quotes doubled, nothing else.
pub fn escape_sql(s: &str) -> String {
    s.replace('\'', "''")
}

/// `pathStartsWith(prefix)`.
pub fn path_starts_with(prefix: &str) -> String {
    format!("starts_with(path, '{}')", escape_sql(prefix))
}

fn utf8_list(name: &str) -> Field {
    Field::new(name, DataType::List(Arc::new(Field::new("item", DataType::Utf8, true))), true)
}

/// `buildSchema()`, field for field, except that `vector` and
/// `pooled_colbert_48d` have nullable items: Node declares them non-nullable,
/// and every table it creates stores them nullable.
pub fn build_schema(vector_dim: i32) -> Schema {
    Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("path", DataType::Utf8, false),
        Field::new("hash", DataType::Utf8, false),
        Field::new("content", DataType::Utf8, false),
        Field::new("display_text", DataType::Utf8, false),
        Field::new("start_line", DataType::Int32, false),
        Field::new("end_line", DataType::Int32, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), vector_dim),
            false,
        ),
        Field::new("chunk_index", DataType::Int32, true),
        Field::new("is_anchor", DataType::Boolean, true),
        Field::new("context_prev", DataType::Utf8, true),
        Field::new("context_next", DataType::Utf8, true),
        Field::new("chunk_type", DataType::Utf8, true),
        Field::new("complexity", DataType::Float32, true),
        Field::new("is_exported", DataType::Boolean, true),
        Field::new("colbert", DataType::Binary, true),
        Field::new("colbert_scale", DataType::Float64, true),
        Field::new(
            "pooled_colbert_48d",
            DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), COLBERT_DIM),
            true,
        ),
        Field::new("doc_token_ids", DataType::List(Arc::new(Field::new("item", DataType::Int32, true))), true),
        utf8_list("defined_symbols"),
        utf8_list("referenced_symbols"),
        utf8_list("type_referenced_symbols"),
        utf8_list("member_referenced_symbols"),
        utf8_list("imports"),
        utf8_list("exports"),
        Field::new("role", DataType::Utf8, true),
        Field::new("parent_symbol", DataType::Utf8, true),
        Field::new("file_skeleton", DataType::Utf8, true),
        Field::new("summary", DataType::Utf8, true),
        Field::new("doc_status", DataType::Utf8, true),
    ])
}

/// `ADDITIVE_FIELDS`: columns an older table gains in place.
fn additive_fields() -> Vec<Field> {
    vec![
        utf8_list("type_referenced_symbols"),
        utf8_list("member_referenced_symbols"),
        Field::new("doc_status", DataType::Utf8, true),
    ]
}

/// One column's value for every row of a write, before it is shaped to the
/// table's field.
enum Col<'a> {
    Str(Vec<&'a str>),
    OptStr(Vec<Option<&'a str>>),
    I32(Vec<Option<i32>>),
    Bool(Vec<bool>),
    F32(Vec<Option<f32>>),
    F64(Vec<f64>),
    Bin(Vec<&'a [u8]>),
    F32List(Vec<Option<&'a [f32]>>),
    I32List(Vec<Option<&'a [i32]>>),
    StrList(Vec<&'a [String]>),
}

fn list_offsets(lengths: impl Iterator<Item = usize>) -> arrow_buffer::OffsetBuffer<i32> {
    arrow_buffer::OffsetBuffer::from_lengths(lengths)
}

fn nulls(valid: Vec<bool>) -> Option<arrow_buffer::NullBuffer> {
    if valid.iter().all(|v| *v) { None } else { Some(arrow_buffer::NullBuffer::from(valid)) }
}

/// Shape a column to the table's field, as LanceDB's JS `add` converts a
/// record's value with the table schema.
fn to_array(field: &Field, col: Col<'_>) -> Result<ArrayRef> {
    let name = field.name();
    Ok(match (field.data_type(), col) {
        (DataType::Utf8, Col::Str(v)) => Arc::new(StringArray::from(v)),
        (DataType::Utf8, Col::OptStr(v)) => Arc::new(StringArray::from(v)),
        (DataType::Int32, Col::I32(v)) => Arc::new(Int32Array::from(v)),
        (DataType::Boolean, Col::Bool(v)) => Arc::new(BooleanArray::from(v)),
        (DataType::Float32, Col::F32(v)) => Arc::new(Float32Array::from(v)),
        (DataType::Float64, Col::F64(v)) => Arc::new(Float64Array::from(v)),
        (DataType::Binary, Col::Bin(v)) => Arc::new(BinaryArray::from_vec(v)),
        (DataType::FixedSizeList(item, size), Col::F32List(v)) => {
            let size = *size;
            let mut values: Vec<f32> = Vec::with_capacity(v.len() * size as usize);
            let mut valid = Vec::with_capacity(v.len());
            for x in &v {
                match x {
                    Some(x) => {
                        if x.len() != size as usize {
                            bail!("{name}: got {} values, the column holds {size}", x.len());
                        }
                        values.extend_from_slice(x);
                        valid.push(true);
                    }
                    None => {
                        values.extend(std::iter::repeat_n(0f32, size as usize));
                        valid.push(false);
                    }
                }
            }
            Arc::new(FixedSizeListArray::try_new(
                item.clone(),
                size,
                Arc::new(Float32Array::from(values)),
                nulls(valid),
            )?)
        }
        (DataType::List(item), Col::I32List(v)) => {
            let values: Vec<i32> = v.iter().flat_map(|x| x.unwrap_or(&[]).iter().copied()).collect();
            let offsets = list_offsets(v.iter().map(|x| x.map_or(0, |x| x.len())));
            Arc::new(ListArray::try_new(
                item.clone(),
                offsets,
                Arc::new(Int32Array::from(values)),
                nulls(v.iter().map(|x| x.is_some()).collect()),
            )?)
        }
        (DataType::List(item), Col::StrList(v)) => {
            let values: Vec<&str> = v.iter().flat_map(|x| x.iter().map(String::as_str)).collect();
            let offsets = list_offsets(v.iter().map(|x| x.len()));
            Arc::new(ListArray::try_new(item.clone(), offsets, Arc::new(StringArray::from(values)), None)?)
        }
        (t, _) => bail!("column {name} ({t}) does not take the value gmax writes there"),
    })
}

/// The table's own fields named `names`, in that order.
fn fields_of(schema: &Schema, names: &[&str]) -> Result<Vec<FieldRef>> {
    names
        .iter()
        .map(|n| schema.field_with_name(n).map(|f| Arc::new(f.clone())).map_err(|_| anyhow!("chunks table has no {n} column")))
        .collect()
}

pub(crate) fn is_missing_table(e: &lancedb::Error) -> bool {
    matches!(e, lancedb::Error::TableNotFound { .. })
}

pub struct WriteTable {
    pub db: lancedb::Connection,
    pub vector_dim: i32,
    dir: String,
}

impl WriteTable {
    /// Only the isolated storage worker can construct this permit. Bootstrap
    /// without a seed row so cancellation can never leave a searchable seed.
    #[cfg(target_os = "linux")]
    pub(crate) async fn connect_encrypted(permit: &crate::storage::DatabasePermit<'_>) -> Result<Self> {
        let dir = permit.lance()?;
        let db = lancedb::connect(&dir).execute().await?;
        let writer = Self { db, vector_dim: VECTOR_DIM as i32, dir };
        permit.check()?;
        if writer.open_existing().await?.is_none() {
            permit.before_create()?;
            let schema = Arc::new(build_schema(writer.vector_dim));
            writer.db.create_empty_table(TABLE_NAME, schema).execute().await?;
        }
        permit.check()?;
        Ok(writer)
    }

    pub async fn connect(dir: &str) -> Result<Self> {
        crate::storage::lance(dir)?;
        let db = lancedb::connect(dir).execute().await.context("connect")?;
        Ok(Self { db, vector_dim: VECTOR_DIM as i32, dir: dir.to_string() })
    }

    /// `seedRow()`: the row a new table is created with and that is deleted
    /// straight after.
    fn seed_batch(&self) -> Result<RecordBatch> {
        let schema = Arc::new(build_schema(self.vector_dim));
        let dim = self.vector_dim as usize;
        let zeros = vec![0f32; dim];
        let pooled = vec![0f32; COLBERT_DIM as usize];
        let empty: Vec<String> = Vec::new();
        let cols: Vec<(&str, Col)> = vec![
            ("id", Col::Str(vec!["seed"])),
            ("path", Col::Str(vec![""])),
            ("hash", Col::Str(vec![""])),
            ("content", Col::Str(vec![""])),
            ("display_text", Col::Str(vec![""])),
            ("start_line", Col::I32(vec![Some(0)])),
            ("end_line", Col::I32(vec![Some(0)])),
            ("vector", Col::F32List(vec![Some(&zeros)])),
            ("chunk_index", Col::I32(vec![Some(0)])),
            ("is_anchor", Col::Bool(vec![false])),
            ("context_prev", Col::Str(vec![""])),
            ("context_next", Col::Str(vec![""])),
            ("chunk_type", Col::Str(vec![""])),
            ("complexity", Col::F32(vec![Some(0.0)])),
            ("is_exported", Col::Bool(vec![false])),
            ("colbert", Col::Bin(vec![&[]])),
            ("colbert_scale", Col::F64(vec![1.0])),
            ("pooled_colbert_48d", Col::F32List(vec![Some(&pooled)])),
            ("doc_token_ids", Col::I32List(vec![Some(&[])])),
            ("defined_symbols", Col::StrList(vec![&empty])),
            ("referenced_symbols", Col::StrList(vec![&empty])),
            ("type_referenced_symbols", Col::StrList(vec![&empty])),
            ("member_referenced_symbols", Col::StrList(vec![&empty])),
            ("imports", Col::StrList(vec![&empty])),
            ("exports", Col::StrList(vec![&empty])),
            ("role", Col::Str(vec![""])),
            ("parent_symbol", Col::Str(vec![""])),
            ("file_skeleton", Col::Str(vec![""])),
            ("summary", Col::Str(vec![""])),
            ("doc_status", Col::OptStr(vec![None])),
        ];
        let arrays =
            cols.into_iter().map(|(n, c)| to_array(schema.field_with_name(n)?, c)).collect::<Result<Vec<_>>>()?;
        Ok(RecordBatch::try_new(schema, arrays)?)
    }

    /// `ensureTableUnsafe`: open the table, or create it from the seed row
    /// and delete that row; an existing table is validated and gains the
    /// additive columns it lacks.
    pub async fn ensure_table(&self) -> Result<Table> {
        let _write = index_check::write(&self.dir);
        let table = match self.db.open_table(TABLE_NAME).execute().await {
            Ok(t) => t,
            Err(e) if is_missing_table(&e) => {
                eprintln!("[db] Creating table ({}d)", self.vector_dim);
                let table = self.db.create_table(TABLE_NAME, self.seed_batch()?).execute().await?;
                table.delete("id = 'seed'").await?;
                return Ok(table);
            }
            Err(e) => return Err(e.into()),
        };
        let schema = table.schema().await?;
        let missing: Vec<&str> =
            ["complexity", "is_exported"].into_iter().filter(|r| schema.field_with_name(r).is_err()).collect();
        if !missing.is_empty() {
            bail!(
                "[vector-db] schema missing fields ({}). Please run \"gmax index --reset\" to rebuild the index.",
                missing.join(", ")
            );
        }
        for field in additive_fields() {
            if schema.field_with_name(field.name()).is_ok() {
                continue;
            }
            let add = table
                .add_columns()
                .transform(lancedb::table::NewColumnTransform::AllNulls(Arc::new(Schema::new(vec![field.clone()]))))
                .execute()
                .await;
            if let Err(e) = add {
                // A concurrent writer may have added it.
                if table.schema().await?.field_with_name(field.name()).is_err() {
                    return Err(e.into());
                }
            }
        }
        Ok(table)
    }

    pub(crate) async fn open_existing(&self) -> Result<Option<Table>> {
        match self.db.open_table(TABLE_NAME).execute().await {
            Ok(t) => Ok(Some(t)),
            Err(e) if is_missing_table(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// `insertBatch`: every record shaped as Node's `insertBatch` leaves it
    /// (`display_text`, `context_prev` and `context_next` empty, `summary`
    /// null), the dense width checked.
    pub async fn insert_batch(&self, records: &[Record]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        for rec in records {
            if rec.embedding.vector.len() != self.vector_dim as usize {
                bail!(
                    "Vector dimension mismatch: got {}d, expected {}d. The embedding model tier likely changed without a rebuild — the shared table is fixed-width. Run `gmax repair --rebuild` to rebuild the whole corpus.",
                    rec.embedding.vector.len(),
                    self.vector_dim
                );
            }
        }
        let _write = index_check::write(&self.dir);
        let table = self.ensure_table().await?;
        let schema = table.schema().await?;
        let batch = records_batch(&schema, records)?;
        crate::walk::private::check_sources(records.iter().map(|r| r.path.as_str()))?;
        table.add(batch).execute().await.map_err(|e| {
            let msg = e.to_string();
            if msg.to_lowercase().contains("found field not in schema") {
                anyhow!(
                    "[vector-db] schema mismatch detected (fields: {}). Please run \"gmax index --reset\" to rebuild the index.",
                    schema.fields().iter().map(|f| f.name().as_str()).collect::<Vec<_>>().join(", ")
                )
            } else {
                anyhow!(e)
            }
        })?;
        Ok(())
    }

    /// `hasRowsForDelete`: whether `where_` matches a row, so a delete that
    /// would match nothing makes no version. A query timeout is retried once.
    async fn has_rows_for_delete(table: &Table, where_: &str) -> Result<bool> {
        let mut attempt = 0;
        loop {
            let q = table.query().select(Select::columns(&["id"])).only_if(where_).limit(1);
            let res: Result<Vec<RecordBatch>> = async {
                let stream = q.execute_with_options(crate::store::exec_options()).await?;
                Ok(stream.try_collect::<Vec<_>>().await?)
            }
            .await;
            match res {
                Ok(b) => return Ok(b.iter().any(|b| b.num_rows() > 0)),
                Err(e) if attempt == 0 && is_query_timeout(&e.to_string()) => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }

    async fn delete_paths_where(&self, paths: &[String], id_exclusion: &str) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut unique: Vec<&str> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for p in paths {
            if seen.insert(p.as_str()) {
                unique.push(p);
            }
        }
        let _write = index_check::write(&self.dir);
        let Some(table) = self.open_existing().await? else { return Ok(()) };
        for slice in unique.chunks(DELETE_BATCH) {
            let values = slice.iter().map(|p| format!("'{}'", escape_sql(p))).collect::<Vec<_>>().join(",");
            let where_ = format!("path IN ({values}){id_exclusion}");
            if Self::has_rows_for_delete(&table, &where_).await? {
                table.delete(where_.as_str()).await?;
            }
        }
        Ok(())
    }

    /// `deletePaths`.
    pub async fn delete_paths(&self, paths: &[String]) -> Result<()> {
        self.delete_paths_where(paths, "").await
    }

    /// `deletePathsExcludingIds`.
    pub async fn delete_paths_excluding_ids(&self, paths: &[String], exclude_ids: &[String]) -> Result<()> {
        let exclusion = if exclude_ids.is_empty() {
            String::new()
        } else {
            format!(
                " AND id NOT IN ({})",
                exclude_ids.iter().map(|id| format!("'{}'", escape_sql(id))).collect::<Vec<_>>().join(",")
            )
        };
        self.delete_paths_where(paths, &exclusion).await
    }

    /// `deletePathsWithPrefix`: every row under a folder, slash-terminated so
    /// `/repo/app` never reaches `/repo/app2`. No preflight, as in Node.
    #[allow(dead_code)]
    pub async fn delete_paths_with_prefix(&self, prefix: &str) -> Result<()> {
        let dir = if prefix.ends_with('/') { prefix.to_string() } else { format!("{prefix}/") };
        let _write = index_check::write(&self.dir);
        let Some(table) = self.open_existing().await? else { return Ok(()) };
        table.delete(path_starts_with(&dir).as_str()).await?;
        Ok(())
    }

    /// `patchRowPositions`: move kept rows to new positions with a merge on
    /// `id` that updates `start_line`, `end_line` and `chunk_index`. Only
    /// while a single-column index on `id` is listed (without one Lance's
    /// merge rewrites whole rows); otherwise writes nothing and answers false.
    pub async fn patch_row_positions(&self, patches: &[(String, RowPosition)], paths: &[&str]) -> Result<bool> {
        anyhow::ensure!(patches.len() == paths.len(), "Missing patch source path");
        if patches.is_empty() {
            return Ok(true);
        }
        let _write = index_check::write(&self.dir);
        let Some(table) = self.open_existing().await? else { return Ok(false) };
        let indexed = table.list_indices().await?.iter().any(|i| i.columns.len() == 1 && i.columns[0] == "id");
        if !indexed {
            return Ok(false);
        }
        let schema = table.schema().await?;
        let fields = fields_of(&schema, &["id", "start_line", "end_line", "chunk_index"])?;
        let source = Arc::new(Schema::new(fields.clone()));
        let ids: Vec<&str> = patches.iter().map(|(id, _)| id.as_str()).collect();
        let pos = |f: fn(&RowPosition) -> Option<i32>| Col::I32(patches.iter().map(|(_, p)| f(p)).collect());
        let arrays = vec![
            to_array(&fields[0], Col::Str(ids))?,
            to_array(&fields[1], pos(|p| Some(p.start_line as i32)))?,
            to_array(&fields[2], pos(|p| Some(p.end_line as i32)))?,
            to_array(&fields[3], pos(|p| p.chunk_index.map(|c| c as i32)))?,
        ];
        let batch = RecordBatch::try_new(source.clone(), arrays)?;
        let mut merge = table.merge_insert(&["id"]);
        merge.when_matched_update_all(None);
        crate::walk::private::check_sources(paths.iter().copied())?;
        merge.execute(Box::new(RecordBatchIterator::new(vec![Ok(batch)], source))).await?;
        Ok(true)
    }

    /// `getStoredRows`: 1 file's rows, their embeddings keyed by
    /// `embeddingReuseKey(content)` and each row's id with its kept-row key.
    /// A row whose dense width disagrees with the table, or with no ColBERT
    /// bytes, is left out of both.
    pub async fn get_stored_rows(&self, file_path: &str) -> Result<StoredFileRows> {
        let table = self.ensure_table().await?;
        let columns = [
            "id",
            "path",
            "content",
            "is_anchor",
            "chunk_type",
            "complexity",
            "is_exported",
            "defined_symbols",
            "referenced_symbols",
            "type_referenced_symbols",
            "member_referenced_symbols",
            "imports",
            "exports",
            "role",
            "parent_symbol",
            "file_skeleton",
            "doc_status",
            "start_line",
            "end_line",
            "chunk_index",
            "vector",
            "colbert",
            "colbert_scale",
            "pooled_colbert_48d",
            "doc_token_ids",
        ];
        let q = table
            .query()
            .select(Select::columns(&columns))
            .only_if(format!("path = '{}'", escape_sql(file_path)));
        let batches = crate::store::collect(&q).await?;
        let mut stored = StoredFileRows::default();
        for b in &batches {
            let col = |n: &str| b.column_by_name(n).ok_or_else(|| anyhow!("no {n} column"));
            for i in 0..b.num_rows() {
                let vector = f32_list_at(col("vector")?.as_ref(), i).unwrap_or_default();
                let colbert = bytes_at(col("colbert")?.as_ref(), i).unwrap_or_default();
                if vector.len() != self.vector_dim as usize || colbert.is_empty() {
                    continue;
                }
                let pooled = f32_list_at(col("pooled_colbert_48d")?.as_ref(), i);
                let token_ids = i32_list_at(col("doc_token_ids")?.as_ref(), i);
                let colbert_scale = f64_at(col("colbert_scale")?.as_ref(), i).unwrap_or(1.0);
                let fields = stored_fields(b, i)?;
                let content = fields.content.clone();
                stored.embeddings.insert(
                    reuse_key(&content),
                    Embedding {
                        vector,
                        colbert,
                        colbert_scale,
                        pooled_colbert_48d: pooled.filter(|p| !p.is_empty()),
                        doc_token_ids: token_ids,
                    },
                );
                stored.rows.push(StoredRow {
                    id: str_at(col("id")?.as_ref(), i).unwrap_or_default(),
                    key: kept_row_key_of(&fields),
                    position: RowPosition {
                        start_line: i32_at(col("start_line")?.as_ref(), i).unwrap_or(0) as i64,
                        end_line: i32_at(col("end_line")?.as_ref(), i).unwrap_or(0) as i64,
                        chunk_index: i32_at(col("chunk_index")?.as_ref(), i).map(|v| v as i64),
                    },
                });
            }
        }
        Ok(stored)
    }

    /// `ensureScalarIndex(column, name)` for an index owner with no disk
    /// pressure: a missing B-tree is built; one whose unindexed rows pass 20%
    /// of its indexed rows is replaced; an index on the column under another
    /// name is left alone. Answers built, refreshed, current or skipped.
    pub async fn ensure_scalar_index(&self, column: &str, name: &str) -> Result<&'static str> {
        index_check::checked(&self.dir);
        Ok(self.scalar_index(column, name).await?.0)
    }

    /// The body of `ensureScalarIndex` inside its write gate: the outcome,
    /// the unindexed rows of the index it replaced and the build's time.
    pub(crate) async fn scalar_index(&self, column: &str, name: &str) -> Result<(&'static str, u64, Duration)> {
        let _write = index_check::write(&self.dir);
        let Some(table) = self.open_existing().await? else { return Ok(("skipped", 0, Duration::ZERO)) };
        let indices = table.list_indices().await?;
        let existing = indices.iter().find(|i| i.name == name || i.columns.iter().any(|c| c == column));
        let mut unindexed = 0;
        if let Some(e) = existing {
            if e.name != name {
                return Ok(("current", 0, Duration::ZERO));
            }
            let stats = table.index_stats(&e.name).await?;
            unindexed = stats.as_ref().map_or(0, |s| s.num_unindexed_rows) as u64;
            let indexed = stats.as_ref().map_or(0, |s| s.num_indexed_rows);
            if unindexed as f64 <= 0.2 * (indexed.max(1) as f64) {
                return Ok(("current", 0, Duration::ZERO));
            }
        }
        let start = Instant::now();
        table
            .create_index(&[column], Index::BTree(BTreeIndexBuilder::default()))
            .name(name.to_string())
            .replace(true)
            .execute()
            .await?;
        Ok((if existing.is_some() { "refreshed" } else { "built" }, unindexed, start.elapsed()))
    }
}

fn is_query_timeout(msg: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"Query timeout after \d+ ms\b").unwrap());
    RE.is_match(msg)
}

/// The records as one batch in the table's own column order and types.
pub(crate) fn records_batch(schema: &SchemaRef, records: &[Record]) -> Result<RecordBatch> {
    let mut arrays = Vec::with_capacity(schema.fields().len());
    for field in schema.fields() {
        let r = records;
        let col = match field.name().as_str() {
            "id" => Col::Str(r.iter().map(|x| x.id.as_str()).collect()),
            "path" => Col::Str(r.iter().map(|x| x.path.as_str()).collect()),
            "hash" => Col::Str(r.iter().map(|x| x.hash.as_str()).collect()),
            "content" => Col::Str(r.iter().map(|x| x.row.content.as_str()).collect()),
            "display_text" | "context_prev" | "context_next" => Col::Str(vec![""; r.len()]),
            "start_line" => Col::I32(r.iter().map(|x| Some(x.row.start_line as i32)).collect()),
            "end_line" => Col::I32(r.iter().map(|x| Some(x.row.end_line as i32)).collect()),
            "chunk_index" => Col::I32(r.iter().map(|x| Some(x.row.chunk_index as i32)).collect()),
            "vector" => Col::F32List(r.iter().map(|x| Some(x.embedding.vector.as_slice())).collect()),
            "is_anchor" => Col::Bool(r.iter().map(|x| x.row.is_anchor).collect()),
            "chunk_type" => Col::Str(r.iter().map(|x| x.row.chunk_type.as_str()).collect()),
            "complexity" => Col::F32(r.iter().map(|x| x.row.complexity.map(|c| c as f32)).collect()),
            "is_exported" => Col::Bool(r.iter().map(|x| x.row.is_exported).collect()),
            "colbert" => Col::Bin(r.iter().map(|x| x.embedding.colbert.as_slice()).collect()),
            "colbert_scale" => Col::F64(r.iter().map(|x| x.embedding.colbert_scale).collect()),
            "pooled_colbert_48d" => {
                Col::F32List(r.iter().map(|x| x.embedding.pooled_colbert_48d.as_deref()).collect())
            }
            "doc_token_ids" => Col::I32List(r.iter().map(|x| x.embedding.doc_token_ids.as_deref()).collect()),
            "defined_symbols" => Col::StrList(r.iter().map(|x| x.row.defined_symbols.as_slice()).collect()),
            "referenced_symbols" => Col::StrList(r.iter().map(|x| x.row.referenced_symbols.as_slice()).collect()),
            "type_referenced_symbols" => {
                Col::StrList(r.iter().map(|x| x.row.type_referenced_symbols.as_slice()).collect())
            }
            "member_referenced_symbols" => {
                Col::StrList(r.iter().map(|x| x.row.member_referenced_symbols.as_slice()).collect())
            }
            "imports" => Col::StrList(r.iter().map(|x| x.row.imports.as_slice()).collect()),
            "exports" => Col::StrList(r.iter().map(|x| x.row.exports.as_slice()).collect()),
            "role" => Col::Str(r.iter().map(|x| x.row.role.as_str()).collect()),
            "parent_symbol" => Col::Str(r.iter().map(|x| x.row.parent_symbol.as_str()).collect()),
            "file_skeleton" => Col::Str(r.iter().map(|x| x.row.file_skeleton.as_str()).collect()),
            "summary" => Col::OptStr(vec![None; r.len()]),
            "doc_status" => Col::OptStr(r.iter().map(|x| x.row.doc_status.as_deref()).collect()),
            other => bail!("chunks table column {other} has no value in a gmax record"),
        };
        arrays.push(to_array(field, col)?);
    }
    Ok(RecordBatch::try_new(schema.clone(), arrays)?)
}

// Readers for one cell of a stored row; None for a null.

pub fn str_at(col: &dyn Array, i: usize) -> Option<String> {
    if col.is_null(i) {
        return None;
    }
    match col.data_type() {
        DataType::Utf8 => Some(col.as_string::<i32>().value(i).to_string()),
        DataType::LargeUtf8 => Some(col.as_string::<i64>().value(i).to_string()),
        _ => None,
    }
}

fn bool_at(col: &dyn Array, i: usize) -> Option<bool> {
    if col.is_null(i) { None } else { col.as_boolean_opt().map(|b| b.value(i)) }
}

fn i32_at(col: &dyn Array, i: usize) -> Option<i32> {
    if col.is_null(i) { None } else { col.as_primitive_opt::<Int32Type>().map(|a| a.value(i)) }
}

fn f32_at(col: &dyn Array, i: usize) -> Option<f32> {
    if col.is_null(i) { None } else { col.as_primitive_opt::<Float32Type>().map(|a| a.value(i)) }
}

fn f64_at(col: &dyn Array, i: usize) -> Option<f64> {
    if col.is_null(i) { None } else { col.as_primitive_opt::<arrow_array::types::Float64Type>().map(|a| a.value(i)) }
}

fn list_values(col: &dyn Array, i: usize) -> Option<ArrayRef> {
    if col.is_null(i) {
        return None;
    }
    match col.data_type() {
        DataType::List(_) => Some(col.as_list::<i32>().value(i)),
        DataType::LargeList(_) => Some(col.as_list::<i64>().value(i)),
        DataType::FixedSizeList(_, _) => Some(col.as_fixed_size_list().value(i)),
        _ => None,
    }
}

fn f32_list_at(col: &dyn Array, i: usize) -> Option<Vec<f32>> {
    list_values(col, i).and_then(|v| v.as_primitive_opt::<Float32Type>().map(|a| a.values().to_vec()))
}

fn i32_list_at(col: &dyn Array, i: usize) -> Option<Vec<i32>> {
    list_values(col, i).and_then(|v| v.as_primitive_opt::<Int32Type>().map(|a| a.values().to_vec()))
}

fn str_list_at(col: &dyn Array, i: usize) -> Vec<String> {
    list_values(col, i)
        .map(|v| (0..v.len()).map(|j| str_at(v.as_ref(), j).unwrap_or_default()).collect())
        .unwrap_or_default()
}

fn bytes_at(col: &dyn Array, i: usize) -> Option<Vec<u8>> {
    if col.is_null(i) {
        return None;
    }
    match col.data_type() {
        DataType::Binary => Some(col.as_binary::<i32>().value(i).to_vec()),
        DataType::LargeBinary => Some(col.as_binary::<i64>().value(i).to_vec()),
        _ => None,
    }
}

/// `keptRowFields(row)` for a row read back from the table.
fn stored_fields(b: &RecordBatch, i: usize) -> Result<super::rows::KeptFields> {
    let col = |n: &str| b.column_by_name(n).ok_or_else(|| anyhow!("no {n} column"));
    let opt = |n: &str| b.column_by_name(n);
    Ok(super::rows::KeptFields {
        path: str_at(col("path")?.as_ref(), i).unwrap_or_default(),
        content: str_at(col("content")?.as_ref(), i).unwrap_or_default(),
        is_anchor: bool_at(col("is_anchor")?.as_ref(), i) == Some(true),
        chunk_type: str_at(col("chunk_type")?.as_ref(), i).unwrap_or_default(),
        complexity: f32_at(col("complexity")?.as_ref(), i),
        is_exported: bool_at(col("is_exported")?.as_ref(), i) == Some(true),
        defined_symbols: str_list_at(col("defined_symbols")?.as_ref(), i),
        referenced_symbols: str_list_at(col("referenced_symbols")?.as_ref(), i),
        type_referenced_symbols: opt("type_referenced_symbols").map(|c| str_list_at(c.as_ref(), i)).unwrap_or_default(),
        member_referenced_symbols: opt("member_referenced_symbols")
            .map(|c| str_list_at(c.as_ref(), i))
            .unwrap_or_default(),
        imports: str_list_at(col("imports")?.as_ref(), i),
        exports: str_list_at(col("exports")?.as_ref(), i),
        role: str_at(col("role")?.as_ref(), i).unwrap_or_default(),
        parent_symbol: str_at(col("parent_symbol")?.as_ref(), i).unwrap_or_default(),
        file_skeleton: str_at(col("file_skeleton")?.as_ref(), i).unwrap_or_default(),
        doc_status: opt("doc_status").and_then(|c| str_at(c.as_ref(), i)),
    })
}

#[cfg(test)]
mod tests {
    use super::super::rows::{Embedding, Record, RowPosition, kept_row_key};
    use super::*;
    use crate::chunk::chunker::PreparedRow;

    fn record(path: &str, content: &str, start_line: i64, chunk_index: i64) -> Record {
        Record {
            id: uuid::Uuid::new_v4().to_string(),
            path: path.into(),
            hash: "h".into(),
            row: PreparedRow {
                content: content.into(),
                start_line,
                end_line: start_line + 2,
                chunk_index,
                is_anchor: chunk_index == -1,
                chunk_type: "function".into(),
                complexity: Some(0.3),
                is_exported: true,
                defined_symbols: vec![content.into()],
                referenced_symbols: vec!["x".into()],
                type_referenced_symbols: vec![],
                member_referenced_symbols: vec![],
                role: "DEFINITION".into(),
                parent_symbol: String::new(),
                imports: vec![],
                exports: vec![],
                file_skeleton: String::new(),
                doc_status: None,
            },
            embedding: Embedding {
                vector: vec![0.5; VECTOR_DIM],
                colbert: vec![1, 2, 255],
                colbert_scale: 0.75,
                pooled_colbert_48d: Some(vec![0.25; COLBERT_DIM as usize]),
                doc_token_ids: Some(vec![101, 7, 102]),
            },
        }
    }

    fn temp_store(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("gmaxd-write-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.to_string_lossy().into_owned()
    }

    async fn version(db: &WriteTable) -> u64 {
        db.ensure_table().await.unwrap().version().await.unwrap()
    }

    #[tokio::test]
    async fn create_insert_patch_delete() {
        let dir = temp_store("cycle");
        let db = WriteTable::connect(&dir).await.unwrap();
        let table = db.ensure_table().await.unwrap();
        assert_eq!(table.schema().await.unwrap().as_ref(), &build_schema(VECTOR_DIM as i32));
        assert_eq!(table.count_rows(None).await.unwrap(), 0);
        assert_eq!(table.version().await.unwrap(), 2, "create with the seed row, then its delete");

        let a: Vec<Record> = (0..3).map(|i| record("/r/a.ts", &format!("f{i}"), i * 10, i)).collect();
        let b = record("/r/b/c.ts", "g", 1, 0);
        db.insert_batch(&a).await.unwrap();
        db.insert_batch(std::slice::from_ref(&b)).await.unwrap();

        let stored = db.get_stored_rows("/r/a.ts").await.unwrap();
        assert_eq!(stored.rows.len(), 3);
        for r in &a {
            let s = stored.rows.iter().find(|s| s.id == r.id).unwrap();
            assert_eq!(s.key, kept_row_key(r), "a stored row keys equal to the record it was written from");
            assert_eq!(s.position, RowPosition::of(&r.row));
            assert_eq!(stored.embeddings[&crate::embed::reuse_key(&r.row.content)], r.embedding);
        }

        let moved = vec![(a[1].id.clone(), RowPosition { start_line: 40, end_line: 42, chunk_index: Some(5) })];
        let v = version(&db).await;
        assert!(!db.patch_row_positions(&moved, &["/r/a.ts"]).await.unwrap(), "no id index: no patch");
        assert_eq!(version(&db).await, v);
        assert_eq!(db.ensure_scalar_index("id", "id_idx").await.unwrap(), "built");
        assert_eq!(db.ensure_scalar_index("id", "id_idx").await.unwrap(), "current");
        assert!(db.patch_row_positions(&moved, &["/r/a.ts"]).await.unwrap());
        let stored = db.get_stored_rows("/r/a.ts").await.unwrap();
        let s = stored.rows.iter().find(|s| s.id == a[1].id).unwrap();
        assert_eq!(s.position, moved[0].1);
        assert_eq!(s.key, kept_row_key(&a[1]), "the patch leaves every other column");
        assert_eq!(stored.rows.len(), 3);

        let v = version(&db).await;
        db.delete_paths(&["/nowhere".into()]).await.unwrap();
        assert_eq!(version(&db).await, v, "a delete that matches nothing makes no version");

        db.delete_paths_excluding_ids(&["/r/a.ts".into()], &[a[0].id.clone()]).await.unwrap();
        let left: Vec<String> = db.get_stored_rows("/r/a.ts").await.unwrap().rows.into_iter().map(|r| r.id).collect();
        assert_eq!(left, vec![a[0].id.clone()]);

        db.delete_paths_with_prefix("/r/b").await.unwrap();
        assert!(db.get_stored_rows("/r/b/c.ts").await.unwrap().rows.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn older_table_gains_additive_columns() {
        let dir = temp_store("evolve");
        let db = WriteTable::connect(&dir).await.unwrap();
        let full = build_schema(VECTOR_DIM as i32);
        let old: Vec<Field> = full
            .fields()
            .iter()
            .filter(|f| !["type_referenced_symbols", "member_referenced_symbols", "doc_status"].contains(&f.name().as_str()))
            .map(|f| f.as_ref().clone())
            .collect();
        db.db.create_empty_table(TABLE_NAME, Arc::new(Schema::new(old))).execute().await.unwrap();
        let table = db.ensure_table().await.unwrap();
        let schema = table.schema().await.unwrap();
        for n in ["type_referenced_symbols", "member_referenced_symbols", "doc_status"] {
            assert_eq!(schema.field_with_name(n).unwrap(), full.field_with_name(n).unwrap());
        }
        db.insert_batch(&[record("/r/a.ts", "f", 1, 0)]).await.unwrap();
        assert_eq!(db.get_stored_rows("/r/a.ts").await.unwrap().rows.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
