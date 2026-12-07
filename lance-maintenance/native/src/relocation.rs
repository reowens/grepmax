//! Atomic row movement: append exact values and delete their original
//! addresses in one Update. Existing address-based indexes are never remapped.
//! Small fragments merge whole into one output; a fragment too large to take
//! whole is drained part by part.
use crate::engine::{Receipt, Request, all_indices, row_digest, save_receipt, verify_owner};
use crate::selection::{Source, select_merge};
use anyhow::{Context, Result, ensure};
use arrow_array::{RecordBatch, RecordBatchIterator};
use arrow_row::{RowConverter, SortField};
use arrow_schema::Schema;
use lance::{
    Dataset,
    dataset::{
        WriteMode, WriteParams,
        write::{CommitBuilder, write_fragments},
    },
    index::DatasetIndexExt,
};
use lance_table::{
    format::Fragment,
    transaction::{Operation, TransactionBuilder},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::Arc,
};

/// One output fragment, the size `gmax compact` writes. Half of it is what
/// counts as small, so a store of N bytes settles under 2N/PAYLOAD fragments.
const PAYLOAD: usize = 16 * 1024 * 1024;
/// A merge is planned from data-file sizes; the margin keeps a whole-source
/// merge inside PAYLOAD when rows encode larger than they store.
const MERGE_PLAN: u64 = (PAYLOAD as u64) * 3 / 4;
const ROWS: usize = 1024;
/// Source reads of one attempt, about 3 times its payload when measured, and
/// of its recovery, which reads the sources and the output again.
pub(crate) const READS: u64 = 8 * PAYLOAD as u64;
pub(crate) const RECOVERY_READS: u64 = READS + 4 * PAYLOAD as u64;
const SOURCES: usize = 64;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publication {
    pub name: String,
    pub field: String,
    pub uuid: String,
    pub fragments: Vec<u64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Proof {
    pub addresses: Vec<u64>,
    pub digest: String,
    pub updated: Option<Fragment>,
    pub staged: Vec<Fragment>,
    pub publications: Vec<Publication>,
}
impl Proof {
    pub fn valid(&self, sources: &[u64]) -> bool {
        sources.len() <= SOURCES
            && self.addresses.len() <= ROWS
            && self.addresses.iter().all(|a| sources.contains(&(*a >> 32)))
            && self.updated.as_ref().is_none_or(|f| sources.contains(&f.id))
            && self
                .addresses
                .iter()
                .copied()
                .collect::<BTreeSet<_>>()
                .len()
                == self.addresses.len()
            && (self.digest.is_empty() && self.addresses.is_empty()
                || self.digest.len() == 64 && self.digest.bytes().all(|b| b.is_ascii_hexdigit()))
            && self.staged.len() <= 8
            && self.publications.len() <= 2
            && self.publications.iter().all(|p| {
                matches!(p.field.as_str(), "path" | "content")
                    && uuid::Uuid::parse_str(&p.uuid).is_ok()
            })
    }
}
pub async fn plan(
    dataset: &Dataset,
    root: &Path,
    request: &Request,
) -> Result<Option<crate::repair::Proof>> {
    let all = all_indices(dataset).await?;
    ensure!(
        all.iter()
            .all(|i| i.base_id.is_none() && i.fragment_bitmap.is_some()),
        "Unknown/external relocation index coverage"
    );
    // Coverage belongs to a logical index, not to each physical segment.
    // A fragment covered by any segment must not be moved again merely because
    // another segment covers a different cohort.
    let mut coverage: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut segments: BTreeMap<String, usize> = BTreeMap::new();
    for index in &all {
        if index.fields.len() == 1 {
            let field = dataset.schema().field_path(index.fields[0])?;
            if field == "path" || field == "content" {
                coverage
                    .entry(index.name.clone())
                    .or_default()
                    .extend(index.fragment_bitmap.as_ref().unwrap().iter());
                *segments.entry(index.name.clone()).or_default() += 1;
            }
        }
    }
    let selected = |f: &&Fragment| {
        request
            .selected_fragment_ids
            .as_ref()
            .is_none_or(|ids| ids.contains(&f.id))
    };
    let source_bytes = |f: &Fragment| {
        f.files.iter().try_fold(0u64, |s, file| {
            s.checked_add(fs::metadata(root.join("data").join(&file.path))?.len())
                .context("Source overflow")
        })
    };
    let uncovered = |id: u64| coverage.values().any(|covered| !covered.contains(&(id as u32)));
    // Uncovered fragments index repair cannot train within its source bound.
    let oversized = crate::repair::SOURCE.min(request.source_limit_bytes);
    // The merge orders on manifest row counts and reads file sizes only for
    // the fragments it may take, so it also runs past the whole-manifest scan
    // bound and can bring a store back under it.
    let mut fragments = vec![];
    for f in dataset.manifest.fragments.iter().filter(selected) {
        let live = live_rows(f)?;
        let physical = f.physical_rows.context("Unknown fragment rows")?;
        fragments.push((live, physical - live, physical, f));
    }
    fragments.sort_by_key(|(live, deleted, _, f)| (*live, std::cmp::Reverse(*deleted), f.id));
    let mut sources = vec![];
    for (live, deleted, physical, f) in fragments.into_iter().take(crate::engine::SCAN_FRAGMENTS) {
        let bytes = source_bytes(f)?;
        sources.push(Source {
            id: f.id,
            live_rows: live,
            deleted_rows: deleted,
            live_bytes: (u128::from(bytes) * live as u128 / physical.max(1) as u128) as u64,
            uncovered_oversized: uncovered(f.id) && bytes > oversized,
        });
    }
    let mut picked = select_merge(&sources, PAYLOAD as u64 / 2, MERGE_PLAN, ROWS, SOURCES);
    if picked.is_empty() && crate::engine::scannable(dataset) {
        // Nothing to merge: drain the fragment with the most deleted rows,
        // whatever its size, as far as one output allows.
        let mut candidates = vec![];
        for f in dataset.manifest.fragments.iter().filter(selected) {
            let deleted = f
                .deletion_file
                .as_ref()
                .and_then(|d| d.num_deleted_rows)
                .unwrap_or(0);
            let source = source_bytes(f)?;
            if deleted > 0 || uncovered(f.id) && source > oversized {
                candidates.push((f.id, deleted, source));
            }
        }
        candidates.sort_by_key(|(id, deleted, source)| (std::cmp::Reverse(*deleted), *source, *id));
        picked.extend(candidates.first().map(|(id, _, _)| *id));
    }
    if picked.is_empty() {
        return Ok(None);
    }
    // The moved rows get a new segment on each index after the data commit.
    // Without room for it, refuse before writing; the automatic operation
    // merges segments instead.
    if segments.values().any(|n| *n >= crate::repair::SEGMENTS) {
        ensure!(
            request.operation.as_deref() != Some("repair-relocate"),
            "Relocation index segment bound"
        );
        return Ok(None);
    }
    ensure!(
        !dataset.manifest.uses_stable_row_ids(),
        "Partial relocation requires physical row addresses"
    );
    Ok(Some(crate::repair::Proof {
        fragments: picked,
        name: String::new(),
        field: String::new(),
        merge: vec![],
        output: None,
        orphans: None,
        relocation: Some(Proof {
            addresses: vec![],
            digest: String::new(),
            updated: None,
            staged: vec![],
            publications: vec![],
        }),
    }))
}
fn live_rows(fragment: &Fragment) -> Result<usize> {
    let deleted = fragment.deletion_file.as_ref().map_or(Ok(0), |d| {
        d.num_deleted_rows.context("Unknown deleted rows")
    })?;
    fragment
        .physical_rows
        .context("Unknown fragment rows")?
        .checked_sub(deleted)
        .context("Deleted rows exceed physical rows")
}
fn row_converter(schema: &Schema) -> Result<RowConverter> {
    Ok(RowConverter::new(
        schema
            .fields()
            .iter()
            .map(|f| SortField::new(f.data_type().clone()))
            .collect(),
    )?)
}
fn digest(batches: &[RecordBatch]) -> Result<(usize, String)> {
    let schema = batches.first().context("No relocation rows")?.schema();
    let id_index = schema.index_of("id")?;
    let converter = row_converter(&schema)?;
    let ids = RowConverter::new(vec![SortField::new(
        schema.field(id_index).data_type().clone(),
    )])?;
    let mut rows = BTreeMap::new();
    let mut decoded = 0;
    for batch in batches {
        let values = converter.convert_columns(batch.columns())?;
        let keys = ids.convert_columns(&[batch.column(id_index).clone()])?;
        for n in 0..batch.num_rows() {
            ensure!(!batch.column(id_index).is_null(n), "Null application ID");
            decoded += values.row(n).as_ref().len();
            ensure!(decoded <= PAYLOAD, "Relocation decoded payload bound");
            ensure!(
                rows.insert(
                    keys.row(n).as_ref().to_vec(),
                    Sha256::digest(values.row(n).as_ref())
                )
                .is_none(),
                "Duplicate relocated ID"
            );
        }
    }
    let mut digest = Sha256::new();
    for (id, value) in &rows {
        digest.update((id.len() as u64).to_le_bytes());
        digest.update(id);
        digest.update(value);
    }
    Ok((rows.len(), crate::hex(digest.finalize())))
}
pub async fn execute(
    dataset: &mut Dataset,
    root: &Path,
    receipt: &mut Receipt,
    request: &Request,
) -> Result<()> {
    let sources = receipt.repair.as_ref().unwrap().fragments.clone();
    let mut fragments = vec![];
    // Take live rows by address, in the planned source order. A sequential
    // fragment scan schedules whole column pages, so on wide rows it reads
    // about the whole fragment to return a few rows and exhausts the source
    // read allowance.
    let mut live = vec![];
    for source in &sources {
        let fragment = dataset
            .get_fragment(*source as usize)
            .context("Relocation source missing")?;
        let deleted = fragment.get_deletion_vector().await?;
        let physical =
            u32::try_from(fragment.physical_rows().await?).context("Fragment row bound")?;
        live.extend(
            (0..physical)
                .filter(|offset| !deleted.as_ref().is_some_and(|d| d.contains(*offset)))
                .take(ROWS - live.len())
                .map(|offset| (source << 32) | u64::from(offset)),
        );
        fragments.push(fragment);
    }
    let converter = row_converter(&Schema::from(dataset.schema()))?;
    let mut batches = vec![];
    let mut addresses = vec![];
    let mut payload = 0;
    let mut step = 1;
    while addresses.len() < live.len() {
        let wanted = &live[addresses.len()..(addresses.len() + step).min(live.len())];
        let batch = dataset.take_rows(wanted, dataset.schema().clone()).await?;
        ensure!(batch.num_rows() == wanted.len(), "Relocation source rows changed");
        ensure!(
            batch.get_array_memory_size() <= 64 * 1024 * 1024,
            "Decoded take batch exceeds memory bound"
        );
        // Measure rows exactly as the digest does, so a chosen batch always
        // passes its decoded payload bound.
        let rows = converter.convert_columns(batch.columns())?;
        let mut chosen = 0;
        while chosen < batch.num_rows() && payload + rows.row(chosen).as_ref().len() <= PAYLOAD {
            payload += rows.row(chosen).as_ref().len();
            chosen += 1;
        }
        if chosen == 0 {
            ensure!(!batches.is_empty(), "One row exceeds relocation payload bound");
            break;
        }
        addresses.extend_from_slice(&wanted[..chosen]);
        batches.push(batch.slice(0, chosen));
        if chosen < batch.num_rows() {
            break;
        }
        step = ((PAYLOAD - payload) / (payload / addresses.len()).max(1)).clamp(1, 64);
    }
    if addresses.is_empty() {
        // Entirely deleted sources need no copying or retraining.
        for fragment in &fragments {
            ensure!(
                fragment.count_rows(None).await? == 0,
                "Empty relocation selection with live source"
            );
        }
    }
    let (rows, hash) = if batches.is_empty() {
        (0, crate::hex(Sha256::digest([])))
    } else {
        digest(&batches)?
    };
    receipt.rows_verified = rows;
    receipt.source_rows_digest = hash.clone();
    {
        let proof = receipt
            .repair
            .as_mut()
            .unwrap()
            .relocation
            .as_mut()
            .unwrap();
        proof.addresses = addresses.clone();
        proof.digest = hash;
    }
    receipt.phase = "copying".into();
    save_receipt(dataset, root, receipt).await?;
    let staged = if batches.is_empty() {
        vec![]
    } else {
        let reader = RecordBatchIterator::new(
            batches.into_iter().map(Ok),
            Arc::new(Schema::from(dataset.schema())),
        );
        let transaction = write_fragments(
            Arc::new(dataset.clone()),
            reader,
            WriteParams {
                mode: WriteMode::Append,
                max_rows_per_group: 64,
                max_rows_per_file: ROWS,
                // The payload bound already holds the rows; one output file.
                max_bytes_per_file: 4 * PAYLOAD,
                ..Default::default()
            },
        )
        .await?;
        let Operation::Append { fragments } = transaction.operation else {
            anyhow::bail!("Unexpected staged write operation")
        };
        fragments
    };
    if !staged.is_empty() {
        ensure!(staged.len() == 1, "Relocation output split");
        let candidate = row_digest(dataset, staged.clone()).await?;
        ensure!(
            candidate.0 == rows && candidate.1 == receipt.source_rows_digest,
            "Uncommitted relocated values differ"
        );
    }
    // A source whose live rows all moved is removed; only the source where the
    // payload ran out keeps rows, and sources after it are untouched.
    let mut removed = vec![];
    let mut updated = None;
    for fragment in &fragments {
        let id = fragment.id() as u64;
        let moved: Vec<_> = addresses.iter().filter(|a| *a >> 32 == id).collect();
        if moved.is_empty() {
            if fragment.count_rows(None).await? == 0 {
                removed.push(id);
            }
            continue;
        }
        let predicate = format!(
            "_rowaddr IN ({})",
            moved.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",")
        );
        match fragment.clone().delete(&predicate).await? {
            None => removed.push(id),
            Some(f) => {
                ensure!(updated.is_none(), "Relocation drained more than one source in part");
                updated = Some(f.metadata().clone());
            }
        }
    }
    {
        let proof = receipt
            .repair
            .as_mut()
            .unwrap()
            .relocation
            .as_mut()
            .unwrap();
        proof.updated = updated.clone();
        proof.staged = staged.clone();
    }
    save_receipt(dataset, root, receipt).await?;
    crate::engine::qualification_checkpoint(request, "after-relocation-stage")?;
    verify_owner(request, root, false)?;
    ensure!(
        dataset.latest_version_id().await? == receipt.before_version,
        "Head changed before relocation publication"
    );
    let operation = Operation::Update {
        removed_fragment_ids: removed,
        updated_fragments: updated.into_iter().collect(),
        new_fragments: staged,
        fields_modified: vec![],
        compacted_sstables: vec![],
        mem_wal_dir_id: None,
        fields_for_preserving_frag_bitmap: vec![],
        update_mode: None,
        inserted_rows_filter: None,
        updated_fragment_offsets: None,
    };
    *dataset = CommitBuilder::new(Arc::new(dataset.clone()))
        .execute(TransactionBuilder::new(dataset.version_id(), operation).build())
        .await?;
    crate::engine::qualification_checkpoint(request, "after-data-commit")?;
    receipt.after_version = Some(dataset.version_id());
    save_receipt(dataset, root, receipt).await?;
    // Every intermediate head is valid. Persist each staged scalar UUID before
    // publication so recovery can prove either the data-only or indexed head.
    let replacements: Vec<_> = dataset
        .manifest
        .fragments
        .iter()
        .filter(|f| {
            !receipt.selected_fragment_ids.contains(&f.id)
                && receipt
                    .repair
                    .as_ref()
                    .unwrap()
                    .relocation
                    .as_ref()
                    .unwrap()
                    .staged
                    .iter()
                    .any(|s| s.files == f.files)
        })
        .map(|f| f.id)
        .collect();
    for field in ["path", "content"] {
        if replacements.is_empty() {
            break;
        }
        let all = all_indices(dataset).await?;
        let examples: Vec<_> = all
            .iter()
            .filter(|i| {
                i.fields.len() == 1
                    && dataset
                        .schema()
                        .field_path(i.fields[0])
                        .is_ok_and(|s| s == field)
            })
            .collect();
        ensure!(
            examples.len() <= 1 || examples.iter().all(|i| i.name == examples[0].name),
            "Multiple logical scalar indexes on relocation field"
        );
        let Some(example) = examples.first() else {
            continue;
        };
        ensure!(
            examples.len() < crate::repair::SEGMENTS,
            "Relocation index segment bound"
        );
        let name = example.name.clone();
        let (kind, settings) = crate::repair::params(example, field)?;
        let head = dataset.version_id();
        let segment = dataset
            .create_index_builder(&[field], kind, &settings)
            .name(name.clone())
            .replace(true)
            .fragments(replacements.iter().map(|id| *id as u32).collect())
            .execute_uncommitted()
            .await?;
        receipt
            .repair
            .as_mut()
            .unwrap()
            .relocation
            .as_mut()
            .unwrap()
            .publications
            .push(Publication {
                name: name.clone(),
                field: field.into(),
                uuid: segment.uuid.to_string(),
                fragments: replacements.clone(),
            });
        save_receipt(dataset, root, receipt).await?;
        verify_owner(request, root, false)?;
        ensure!(
            dataset.latest_version_id().await? == head,
            "Head changed before relocation index commit"
        );
        dataset
            .commit_existing_index_segments(&name, field, vec![segment])
            .await?;
        crate::engine::qualification_checkpoint(request, &format!("after-{field}-commit"))?;
        receipt.after_version = Some(dataset.version_id());
        save_receipt(dataset, root, receipt).await?;
    }
    Ok(())
}
pub async fn verify(
    before: &Dataset,
    after: &Dataset,
    receipt: &Receipt,
    proof: &Proof,
) -> Result<usize> {
    ensure!(
        before.schema() == after.schema(),
        "Relocation schema changed"
    );
    let sources = &receipt.selected_fragment_ids;
    let old: BTreeMap<_, _> = before
        .manifest
        .fragments
        .iter()
        .map(|f| (f.id, f))
        .collect();
    let new: BTreeMap<_, _> = after.manifest.fragments.iter().map(|f| (f.id, f)).collect();
    for (id, fragment) in &old {
        if sources.contains(id) {
            // Each source lost exactly the rows that moved: all of them when
            // removed, none when untouched, the moved ones when updated.
            let moved = proof.addresses.iter().filter(|a| *a >> 32 == *id).count();
            let left = match new.get(id) {
                None => 0,
                Some(f) if f == fragment => live_rows(fragment)?,
                Some(f) => {
                    ensure!(
                        moved > 0 && proof.updated.as_ref() == Some(*f),
                        "Relocation source deletion changed"
                    );
                    live_rows(f)?
                }
            };
            ensure!(
                live_rows(fragment)? == left + moved,
                "Relocation source rows not accounted for"
            );
        } else {
            ensure!(
                new.get(id) == Some(fragment),
                "Unselected relocation fragment changed"
            );
        }
    }
    let replacements: Vec<_> = new
        .values()
        .filter(|f| !old.contains_key(&f.id))
        .map(|f| (*f).clone())
        .collect();
    ensure!(
        replacements.len() == proof.staged.len()
            && replacements.len() <= 1
            && replacements
                .iter()
                .all(|f| proof.staged.iter().any(|s| s.files == f.files
                    && s.physical_rows == f.physical_rows
                    && f.deletion_file.is_none())),
        "Unplanned relocated output"
    );
    let candidate = if replacements.is_empty() {
        (0, crate::hex(Sha256::digest([])))
    } else {
        row_digest(after, replacements).await?
    };
    ensure!(
        candidate.0 == proof.addresses.len()
            && candidate.1 == proof.digest
            && candidate.1 == receipt.source_rows_digest,
        "Relocated all-field proof changed"
    );
    // Check the saved row identities against the protected source, in bounded
    // batches. This also prevents a forged address list from authorizing loss.
    ensure!(
        sources.iter().all(|id| old.contains_key(id)),
        "Protected source missing"
    );
    let mut original = vec![];
    for addresses in proof.addresses.chunks(64) {
        // FileFragment.take uses *logical* positions after deletion filtering.
        // Dataset.take_rows resolves physical row IDs for this non-stable table.
        original.push(before.take_rows(addresses, before.schema().clone()).await?);
    }
    if !original.is_empty() {
        ensure!(
            digest(&original)? == candidate,
            "Protected selected rows differ"
        );
    }
    ensure!(
        before.count_rows(None).await? == after.count_rows(None).await?,
        "Relocation live row count changed"
    );
    let indices = all_indices(after).await?;
    for old_index in all_indices(before).await? {
        let expected: BTreeSet<_> = old_index
            .fragment_bitmap
            .as_ref()
            .context("Unknown original coverage")?
            .iter()
            .filter(|id| new.contains_key(&(*id as u64)))
            .collect();
        if expected.is_empty() && !indices.iter().any(|i| i.uuid == old_index.uuid) {
            continue;
        }
        let found = indices
            .iter()
            .find(|i| i.uuid == old_index.uuid)
            .context("Original index lost during relocation")?;
        ensure!(
            found.name == old_index.name
                && found.fields == old_index.fields
                && found.index_details == old_index.index_details,
            "Original index contract changed"
        );
        let original: BTreeSet<_> = old_index
            .fragment_bitmap
            .as_ref()
            .context("Unknown original coverage")?
            .iter()
            .collect();
        let actual: BTreeSet<_> = found
            .fragment_bitmap
            .as_ref()
            .context("Original index coverage lost")?
            .iter()
            .collect();
        // Update may retain bits naming a retired source. Only their effective
        // intersection contributes coverage; no old segment may claim a new
        // replacement address, or lose coverage for a surviving fragment.
        ensure!(
            actual.is_subset(&original)
                && actual
                    .iter()
                    .copied()
                    .filter(|id| new.contains_key(&(*id as u64)))
                    .collect::<BTreeSet<_>>()
                    == expected,
            "Original coverage changed outside removed source"
        );
    }
    let old_ids: BTreeSet<_> = all_indices(before).await?.iter().map(|i| i.uuid).collect();
    for index in indices.iter().filter(|i| !old_ids.contains(&i.uuid)) {
        let publication = proof
            .publications
            .iter()
            .find(|p| p.uuid == index.uuid.to_string())
            .context("Unknown relocation index publication")?;
        ensure!(
            index.name == publication.name
                && index
                    .fragment_bitmap
                    .as_ref()
                    .context("New scalar coverage missing")?
                    .iter()
                    .map(u64::from)
                    .collect::<BTreeSet<_>>()
                    == publication.fragments.iter().copied().collect(),
            "Relocation scalar coverage changed"
        );
    }
    Ok(candidate.0)
}
