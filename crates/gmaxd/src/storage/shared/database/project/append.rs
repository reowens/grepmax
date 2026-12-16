//! Single-writer recovery for the synthetic project. A cancelled Lance
//! future says nothing about the manifest. Only a new pinned snapshot,
//! after the previous worker has exited, can authorize a retry.
use super::{Project, Store, WriteTable, codec, table};
use crate::chunk::sha256_hex;
use crate::write::rows::Record;
use anyhow::{Context, Result, ensure};
use arrow_array::RecordBatch;
use arrow_row::{RowConverter, SortField};
use lancedb::query::QueryBase;
use lancedb::table::AddDataBuilder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    operation: u64,
    base: u64,
    before: usize,
    rows: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Recovery {
    Clean,
    Retry(u64),
    Committed(u64),
}

// Use logical Arrow rows, as in compaction. Physical buffers, batch
// boundaries and scan order can change across a Lance round trip.
fn fingerprints(batches: &[RecordBatch]) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for batch in batches {
        let fields = batch.schema().fields().iter().map(|f| SortField::new(f.data_type().clone())).collect();
        let converter = RowConverter::new(fields)?;
        let rows = converter.convert_columns(batch.columns())?;
        let ids = batch.column_by_name("id").context("Missing row IDs.")?;
        for i in 0..batch.num_rows() {
            let id = table::str_at(ids, i).context("Missing row ID.")?;
            ensure!(result.insert(id, sha256_hex(rows.row(i).data())).is_none(), "Duplicate row ID.");
        }
    }
    Ok(result)
}

impl Intent {
    async fn observed(&self, snapshot: &Store) -> Result<BTreeMap<String, String>> {
        ensure!((1..=64).contains(&self.rows.len()));
        let ids = self.rows.keys().map(|id| format!("'{}'", table::escape_sql(id))).collect::<Vec<_>>();
        let query = snapshot.table.query().only_if(format!("id IN ({})", ids.join(",")))
            .limit(self.rows.len() + 1);
        fingerprints(&crate::store::collect(&query).await?)
    }

    async fn matches(&self, snapshot: &Store) -> Result<bool> {
        let actual = self.observed(snapshot).await?;
        if snapshot.version == self.base {
            ensure!(snapshot.rows == self.before && actual.is_empty(), "Ambiguous append at base version.");
            return Ok(false);
        }
        ensure!(self.base.checked_add(1) == Some(snapshot.version)
            && self.before.checked_add(self.rows.len()) == Some(snapshot.rows)
            && actual == self.rows, "Inconsistent append. Refusing replay.");
        Ok(true)
    }
}

impl Project<'_> {
    fn journal_key(&self, slot: Option<u64>) -> Result<Vec<u8>> {
        let name = slot.map_or_else(|| "pending".into(), |id| id.to_string());
        codec::meta_key_parts(&["guest-append-v1", &self.permit.store.id, self.prefix, &name])
    }

    fn journal(&self, slot: Option<u64>) -> Result<Option<Intent>> {
        let key = self.journal_key(slot)?;
        self.meta.read(|txn| Ok(txn.get(&key)?.map(serde_json::from_slice).transpose()?))
    }

    fn pending(&self) -> Result<Option<Intent>> {
        self.journal(None)
    }

    pub(super) fn require_settled(&self) -> Result<()> {
        ensure!(self.pending()?.is_none(), "Append recovery required.");
        Ok(())
    }

    // The intent must reach disk before submission. Completing it moves
    // the same bytes to an idempotency receipt in one LMDB transaction.
    fn persist(&self, intent: &Intent, complete: bool) -> Result<()> {
        let pending = self.journal_key(None)?;
        let receipt = self.journal_key(Some(intent.operation))?;
        let bytes = serde_json::to_vec(intent)?;
        self.check()?;
        self.before_write()?;
        self.meta.write(|txn| {
            ensure!(txn.get(&receipt)?.is_none());
            if complete {
                ensure!(txn.get(&pending)? == Some(bytes.as_slice()));
                txn.put(&receipt, &bytes)?;
                ensure!(txn.del(&pending)?);
            } else {
                ensure!(txn.get(&pending)?.is_none());
                txn.put(&pending, &bytes)?;
            }
            self.before_write()
        })?;
        self.meta.sync_encrypted()?;
        self.check()
    }

    pub(super) async fn reconcile(&self, snapshot: &Store) -> Result<Recovery> {
        self.check()?;
        let Some(intent) = self.pending()? else { return Ok(Recovery::Clean) };
        ensure!(self.journal(Some(intent.operation))?.is_none());
        let committed = intent.matches(snapshot).await?;
        self.check()?;
        if !committed {
            return Ok(Recovery::Retry(intent.operation));
        }
        self.persist(&intent, true)?;
        Ok(Recovery::Committed(intent.operation))
    }

    pub(super) async fn append(
        &self, writer: &WriteTable, operation: u64, mut rows: Vec<Record>,
        before_add: impl Future<Output = Result<()>>,
        configure: impl FnOnce(AddDataBuilder) -> AddDataBuilder,
    ) -> Result<u64> {
        self.check()?;
        ensure!((1..=64).contains(&rows.len()));
        for (i, row) in rows.iter_mut().enumerate() {
            let path = row.path.strip_prefix(self.prefix).context("Foreign project.")?;
            ensure!(path.split('/').all(|part| !matches!(part, "" | "." | "..")));
            // prepare_records assigns random UUIDs. A retry of the same
            // logical request needs the same IDs, including row order.
            let seed = format!("{}:{}:{operation}:{i}", self.permit.store.id, self.prefix);
            row.id = uuid::Uuid::parse_str(&sha256_hex(seed.as_bytes())[..32])?.to_string();
        }
        let table = writer.open_existing().await?.context("Missing encrypted chunks.")?;
        let batch = table::records_batch(&table.schema().await?, &rows)?;
        let digests = fingerprints(std::slice::from_ref(&batch))?;
        let snapshot = Store::open_encrypted(self.permit).await?;
        if let Some(receipt) = self.journal(Some(operation))? {
            ensure!(receipt.operation == operation && receipt.rows == digests, "Changed append request.");
            let version = receipt.base.checked_add(1).context("Invalid receipt.")?;
            self.require_settled()?;
            ensure!(snapshot.version >= version && receipt.observed(&snapshot).await? == receipt.rows,
                "Previously committed rows are missing or changed.");
            self.check()?;
            return Ok(version);
        }
        let intent = Intent { operation, base: snapshot.version, before: snapshot.rows, rows: digests };
        let pending = self.pending()?;
        if let Some(old) = &pending {
            ensure!(self.retry.get() == Some(operation) && *old == intent, "Different or unresolved append.");
        }
        ensure!(!intent.matches(&snapshot).await?);
        before_add.await?;
        if pending.is_none() { self.persist(&intent, false)? }
        self.retry.set(None);
        self.check()?;
        self.before_write()?;
        let result = configure(table.add(batch)).execute().await?;
        self.check()?;
        let fresh = Store::open_encrypted(self.permit).await?;
        ensure!(fresh.version == result.version && intent.matches(&fresh).await?);
        self.persist(&intent, true)?;
        Ok(result.version)
    }
}
