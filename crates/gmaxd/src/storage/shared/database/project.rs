//! One virtual project inside the guest's supervised session. No filesystem
//! discovery, ordinary registry or daemon connection participates.
use super::{DatabasePermit, Env, WriteTable, codec, entry, meta};
use crate::store::Store;
use crate::write::table;
use anyhow::{Result, ensure};
use arrow_array::RecordBatch;
use lancedb::DistanceType;
use lancedb::query::{QueryBase, Select};
use std::cell::Cell;

#[path = "../../../../check/storage/project.rs"]
pub(super) mod fixture;
mod append;

struct Project<'a> {
    permit: &'a DatabasePermit<'a>,
    meta: &'a Env,
    prefix: &'static str,
    key: Vec<u8>,
    binding: Vec<u8>,
    // Consumed on submission. An uncertain outcome requires a new session.
    retry: Cell<Option<u64>>,
}

impl<'a> Project<'a> {
    async fn bind(
        permit: &'a DatabasePermit<'a>, meta: &'a Env, reader: &Store, create: bool,
    ) -> Result<(Self, append::Recovery)> {
        let prefix = "/synthetic/orchard/";
        let key = codec::meta_key_parts(&["guest-project-v1", "orchard"])?;
        let binding = codec::encode_scalar(&codec::JsValue::Str(format!("{}:{prefix}", permit.store.id)));
        let project = Self { permit, meta, prefix, key, binding, retry: Cell::new(None) };
        if create {
            project.before_write()?;
            meta.write(|txn| {
                ensure!(txn.get(&project.key)?.is_none());
                txn.put(&project.key, &project.binding)?;
                project.before_write()
            })?;
            meta.sync_encrypted()?;
        }
        let recovery = project.reconcile(reader).await?;
        if let append::Recovery::Retry(operation) = recovery {
            project.retry.set(Some(operation));
        }
        Ok((project, recovery))
    }

    fn ready(&self) -> Result<()> {
        let p = self.permit;
        p.workspace.check(p.store, p.record, true)?;
        p.access.verify()
    }

    fn before_write(&self) -> Result<()> {
        meta::assert_fresh_disk_mutation_allowed(&entry(&self.permit.workspace.dir, "."))?;
        self.ready()
    }

    fn check(&self) -> Result<()> {
        self.ready()?;
        self.meta.read(|txn| {
            ensure!(txn.get(&self.key)? == Some(self.binding.as_slice()));
            Ok(())
        })
    }

    async fn nearest(
        &self, reader: &Store, vector: Vec<f32>, before_return: impl Future<Output = Result<()>>,
    ) -> Result<Vec<RecordBatch>> {
        self.check()?;
        self.require_settled()?;
        let query = reader.table.query().nearest_to(vector)?
            .distance_type(DistanceType::Cosine)
            .only_if(table::path_starts_with(self.prefix))
            .select(Select::columns(&["path", "content", "start_line"]))
            .limit(1);
        let hits = crate::store::collect(&query).await?;
        before_return.await?;
        self.check()?;
        Ok(hits)
    }
}
