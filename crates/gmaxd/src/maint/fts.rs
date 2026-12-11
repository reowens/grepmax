//! The full-text index refresh: `lance-maintenance/fts.py` (one bounded batch
//! of whole unindexed fragments built as a new `content_idx` segment and
//! committed beside the existing ones) and `src/lib/store/fts-refresh.ts`
//! (`refreshFtsStore`, `runFtsRefresh`: host admission, the attempt receipt and
//! `validResult`). No compaction, no pruning, no data rewritten.

use super::cleanup::{index_text, open, tag_versions};
use super::host::{self, MIB, now_ms};
use crate::lease::{ExclusiveCheck, StoreLease};
use anyhow::{Context, Result, bail, ensure};
use arrow_array::{Array, LargeStringArray, StringArray};
use futures::TryStreamExt;
use lance::Dataset;
use lance::index::DatasetIndexExt;
use lance::table::format::IndexMetadata;
use lance_index::IndexType;
use lance_index::scalar::ScalarIndexParams;
use lance_index::scalar::lance_format::LanceIndexStore;
use lance_index::scalar::IndexStore;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const INDEX: &str = "content_idx";
const MAX_ROWS: u64 = 100_000;
const MAX_CONTENT_BYTES: u64 = 64 * MIB;
const MAX_FRAGMENTS: usize = 10_000;
const MAX_SEGMENTS: usize = 256;
const MAX_GROWTH: u64 = 512 * MIB;
const DISK_MARGIN: u64 = 1024 * MIB;
const MAX_RSS: u64 = 1024 * MIB;
const MAX_MS: u64 = 120_000;
const REQUIRED: [&str; 18] = [
    "lance_tokenizer", "base_tokenizer", "language", "with_position", "max_token_length", "lower_case", "stem",
    "remove_stop_words", "custom_stop_words", "ascii_folding", "min_ngram_length", "max_ngram_length", "prefix_only",
    "block_size", "split_identifiers", "split_on_numerics", "preserve_original", "index_operators",
];

pub struct Request {
    pub run: bool,
    pub check: bool,
    pub expected_version: Option<u64>,
    pub acknowledge_uncertain: Option<String>,
    /// Cancel on SIGINT or SIGTERM, as the gmax command's AbortController
    /// does: the attempt is left uncertain and the run fails "Cleanup
    /// cancelled", the text Node's cleanup runner gives.
    pub interruptible: bool,
}

/// Resolves on the first SIGINT or SIGTERM; never when not `enabled`.
async fn interrupted(enabled: bool) {
    use tokio::signal::unix::{signal, SignalKind};
    if enabled {
        if let (Ok(mut int), Ok(mut term)) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) {
            tokio::select! {
                _ = int.recv() => return,
                _ = term.recv() => return,
            }
        }
    }
    std::future::pending().await
}

fn state_path(store: &Path) -> PathBuf {
    store.join(".gmax-fts-refresh.json")
}

/// `validResult`.
fn valid_result(r: &Value, version: u64, run: bool) -> bool {
    let n = |k: &str| r.get(k).and_then(Value::as_u64);
    let count = |k: &str| n(k).is_some();
    let batch_rows = if r.get("batchRows").is_none() { n("unindexedRows") } else { n("batchRows") };
    let selected = if r.get("selectedFragments").is_none() { n("pendingFragments") } else { n("selectedFragments") };
    let (Some(batch), Some(sel), Some(unindexed), Some(pending)) = (batch_rows, selected, n("unindexedRows"), n("pendingFragments")) else {
        return false;
    };
    let (Some(rows), Some(physical), Some(content), Some(segments), Some(remaining), Some(growth), Some(after)) =
        (n("rows"), n("physicalInputRows"), n("contentBytes"), n("segmentsBefore"), n("remainingRows"), n("newFileBytes"), n("afterVersion"))
    else {
        return false;
    };
    ["12.0.0", "13.0.0", "14.0.2", "15.0.0"].contains(&r["engine"].as_str().unwrap_or(""))
        && r["index"] == INDEX
        && r["outcome"] == if run { "completed" } else { "checked" }
        && n("beforeVersion") == Some(version)
        && r["dataRewritten"] == false
        && count("elapsedMs")
        && r.get("batchRows").is_none() == r.get("selectedFragments").is_none()
        && batch <= unindexed
        && batch <= physical
        && sel <= pending
        && (batch > 0 || unindexed == 0)
        && (batch == 0 || sel > 0)
        && (sel < pending || batch == unindexed)
        && unindexed <= rows
        && physical <= 100_000
        && content <= 64 * MIB
        && pending <= 10_000
        && segments > 0
        && segments < 256
        && growth <= MAX_GROWTH
        && remaining == unindexed - if run { batch } else { 0 }
        && after == version + u64::from(run && batch > 0)
        && r["beforeFingerprint"].as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// `readFtsRefreshState`.
pub fn read_state(store: &Path) -> Result<Option<Value>> {
    let identity = host::realpath(store)?;
    let Some(mut state) = host::read_receipt(&state_path(&identity), true)? else { return Ok(None) };
    let int = |k: &str| state.get(k).and_then(Value::as_i64);
    let outcome = state["outcome"].as_str().unwrap_or("").to_string();
    let attempt_ok = state["attemptId"].as_str().is_some_and(|s| s.len() == 36 && s.bytes().all(|b| b == b'-' || b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    let valid = int("schemaVersion") == Some(1)
        && state["storeIdentity"].is_string()
        && attempt_ok
        && int("expectedVersion").is_some_and(|v| v >= 1)
        && int("startedAt").is_some()
        && ["running", "uncertain", "completed"].contains(&outcome.as_str())
        && (outcome != "completed"
            || (int("finishedAt").is_some() && valid_result(&state["result"], state["expectedVersion"].as_u64().unwrap_or(0), true)));
    ensure!(valid, "FTS refresh state is invalid; inspect before retry");
    if outcome == "running" || state["storeIdentity"].as_str() != Some(&host::identity_string(&identity)) {
        state["outcome"] = json!("uncertain");
    }
    Ok(Some(state))
}

fn write_state(state: &Value) -> Result<()> {
    let store = PathBuf::from(state["storeIdentity"].as_str().context("storeIdentity")?);
    read_state(&store)?;
    let target = state_path(&store);
    let t = target.clone();
    host::write_receipt(&store, &target, move |id| PathBuf::from(format!("{}.{id}.tmp", t.display())), state)
}

/// `localTable`.
fn local_table(input: &Path) -> Result<PathBuf> {
    let stat = std::fs::symlink_metadata(input)?;
    ensure!(
        stat.is_dir() && input.file_name().is_some_and(|n| n == "chunks.lance"),
        "FTS refresh requires an existing local chunks.lance directory"
    );
    host::realpath(input)
}

/// The parent's `check`: Linux only, containment, disk headroom, host memory,
/// swap growth and this process's sampled RSS.
fn check(store: &Path, initial_swap: Option<u64>, sample_rss: bool) -> Result<()> {
    ensure!(cfg!(target_os = "linux"), "Explicit FTS refresh is currently qualified for Linux only");
    host::assert_mutation_allowed(store)?;
    match host::available_disk_bytes(store) {
        Some(free) if free >= MAX_GROWTH + DISK_MARGIN => {}
        _ => bail!("FTS refresh disk headroom unavailable"),
    }
    let (available, swap) = host::memory()?;
    if available < 8 * 1024 * MIB || initial_swap.is_some_and(|s| swap.saturating_sub(s) > 512 * MIB) {
        bail!("FTS refresh host memory admission refused");
    }
    if sample_rss && !host::rss().is_some_and(|r| r <= MAX_RSS) {
        bail!("FTS refresh helper RSS limit exceeded or unavailable");
    }
    Ok(())
}

fn table_bytes(table: &Path) -> Result<u64> {
    Ok(host::inventory(table)?.values().map(|v| v.0).sum())
}

/// `fts.py` indices: every segment, and the `content_idx` ones, which must be
/// inverted indexes over `content`.
async fn indices(ds: &Dataset) -> Result<(Vec<IndexMetadata>, Vec<IndexMetadata>)> {
    let all = ds.load_indices().await?.as_ref().clone();
    ensure!(all.len() <= MAX_SEGMENTS, "segments");
    let content = ds.schema().field("content").context("index")?.id;
    let selected: Vec<_> = all.iter().filter(|i| i.name == INDEX).cloned().collect();
    ensure!(
        !selected.is_empty()
            && selected.len() <= MAX_SEGMENTS
            && selected.iter().all(|i| i.fields == [content]
                && i.index_details.as_ref().is_some_and(|d| d.type_url.ends_with("InvertedIndexDetails"))),
        "index"
    );
    Ok((all, selected))
}

/// `stored_index_config`: the tokenizer parameters a physical index file
/// carries in its schema metadata under `params`.
async fn stored_index_config(ds: &Dataset, root: &Path, uuid: &str, file: &str) -> Result<Map<String, Value>> {
    let path = root.join("_indices").join(uuid).join(file);
    let stat = std::fs::symlink_metadata(&path).context("index")?;
    ensure!(stat.is_file() && stat.len() > 0 && stat.len() <= MIB, "index");
    let store = LanceIndexStore::new(
        ds.object_store(None).await?,
        ds.indices_dir().child(uuid),
        Arc::new(lance::cache::LanceCache::no_cache()),
    );
    let reader = store.open_index_file(file).await?;
    let raw = reader.schema().metadata.get("params").context("index")?.clone();
    ensure!(raw.len() <= 64 * 1024, "index");
    let Value::Object(p) = serde_json::from_str::<Value>(&raw)? else { bail!("index") };
    let keys: BTreeSet<&str> = p.keys().map(String::as_str).collect();
    ensure!(
        keys == REQUIRED.into_iter().collect()
            && p["lance_tokenizer"] == "text"
            && p["base_tokenizer"].as_str().is_some_and(|s| !s.is_empty())
            && p["language"].as_str().is_some_and(|s| !s.is_empty()),
        "index"
    );
    Ok(p)
}

/// `index_config`: one logical `content_idx` over a string `content` with
/// row documents, segment format versions 1 to 3, and every segment's
/// physical parameters equal. Returns them with the row granularity and the
/// highest format version.
async fn index_config(ds: &Dataset, root: &Path) -> Result<(Map<String, Value>, i32)> {
    let descriptions: Vec<_> = ds.describe_indices(None).await?.into_iter().filter(|d| d.name() == INDEX).collect();
    let content = ds.schema().field("content").context("index")?;
    ensure!(
        descriptions.len() == 1
            && descriptions[0].field_ids() == [content.id as u32]
            && descriptions[0].type_url().ends_with("InvertedIndexDetails"),
        "index"
    );
    let d = &descriptions[0];
    let details: Value = serde_json::from_str(&d.details()?)?;
    ensure!(
        matches!(content.data_type(), arrow_schema::DataType::Utf8 | arrow_schema::DataType::LargeUtf8)
            && details["document_granularity"] == "row",
        "index"
    );
    let segments = d.segments();
    ensure!(
        !segments.is_empty() && segments.iter().all(|s| (1..=3).contains(&s.index_version) && s.base_id.is_none()),
        "index"
    );
    let mut configs = vec![];
    for s in segments {
        configs.push(stored_index_config(ds, root, &s.uuid.to_string(), "metadata.lance").await?);
    }
    ensure!(configs.iter().all(|c| *c == configs[0]), "index");
    let mut config = configs.swap_remove(0);
    config.insert("document_granularity".into(), json!("row"));
    Ok((config, segments.iter().map(|s| s.index_version).max().unwrap_or(1)))
}

fn covered(selected: &[IndexMetadata]) -> BTreeSet<u32> {
    selected.iter().filter_map(|i| i.fragment_bitmap.as_ref()).flat_map(|b| b.iter()).collect()
}

async fn unindexed_rows(ds: &Dataset) -> Result<u64> {
    let stats: Value = serde_json::from_str(&ds.index_statistics(INDEX).await?)?;
    stats["num_unindexed_rows"].as_u64().context("coverage")
}

struct Plan {
    report: Map<String, Value>,
    fragments: Value,
    batch: Vec<u32>,
}

/// `prepare`: the pending fragments and a deterministic prefix of whole ones
/// within 100,000 physical rows and 64 MiB of content.
async fn prepare(ds: &Dataset, all: &[IndexMetadata], selected: &[IndexMetadata]) -> Result<Plan> {
    ensure!(selected.len() < MAX_SEGMENTS, "segments");
    let fragments = ds.get_fragments();
    ensure!(fragments.len() <= MAX_FRAGMENTS, "fragments");
    let covered = covered(selected);
    let mut pending: Vec<_> = fragments.iter().filter(|f| !covered.contains(&(f.id() as u32))).collect();
    pending.sort_by_key(|f| f.id());
    let unindexed = unindexed_rows(ds).await?;
    let mut pending_physical = 0u64;
    for f in &pending {
        pending_physical += f.physical_rows().await? as u64;
    }
    ensure!(unindexed <= pending_physical, "coverage");
    // The segment commit drops zero-coverage placeholders; refuse that case.
    ensure!(
        unindexed == 0 || selected.iter().all(|i| i.fragment_bitmap.as_ref().is_some_and(|b| !b.is_empty())),
        "index"
    );
    let (mut content_bytes, mut live_rows, mut physical_rows) = (0u64, 0u64, 0u64);
    let mut batch = vec![];
    for f in &pending {
        let f_physical = f.physical_rows().await? as u64;
        if physical_rows + f_physical > MAX_ROWS {
            ensure!(!batch.is_empty(), "rows");
            break;
        }
        let (mut f_bytes, mut f_rows) = (0u64, 0u64);
        let mut scan = ds.scan();
        scan.with_fragments(vec![f.metadata().clone()]).project(&["content"])?.batch_size(256).batch_readahead(1);
        let mut stream = scan.try_into_stream().await?;
        while let Some(b) = stream.try_next().await? {
            f_rows += b.num_rows() as u64;
            let col = b.column(0);
            f_bytes += if let Some(a) = col.as_any().downcast_ref::<StringArray>() {
                (0..a.len()).filter(|i| a.is_valid(*i)).map(|i| a.value_length(i) as u64).sum::<u64>()
            } else if let Some(a) = col.as_any().downcast_ref::<LargeStringArray>() {
                (0..a.len()).filter(|i| a.is_valid(*i)).map(|i| a.value_length(i) as u64).sum::<u64>()
            } else {
                bail!("index")
            };
            if content_bytes + f_bytes > MAX_CONTENT_BYTES {
                break;
            }
        }
        if content_bytes + f_bytes > MAX_CONTENT_BYTES {
            ensure!(!batch.is_empty() && live_rows > 0, "content-bytes");
            break;
        }
        ensure!(f_rows == f.count_rows(None).await? as u64, "coverage");
        batch.push(f.id() as u32);
        physical_rows += f_physical;
        live_rows += f_rows;
        content_bytes += f_bytes;
    }
    ensure!(live_rows <= unindexed && !(batch.len() == pending.len() && live_rows != unindexed), "coverage");
    ensure!(unindexed == 0 || live_rows > 0, "rows");
    ensure!(live_rows == 0 || all.len() < MAX_SEGMENTS, "segments");
    let mut report = Map::new();
    report.insert("rows".into(), json!(ds.count_rows(None).await?));
    report.insert("unindexedRows".into(), json!(unindexed));
    report.insert("batchRows".into(), json!(live_rows));
    report.insert("selectedFragments".into(), json!(batch.len()));
    report.insert("physicalInputRows".into(), json!(physical_rows));
    report.insert("contentBytes".into(), json!(content_bytes));
    report.insert("pendingFragments".into(), json!(pending.len()));
    report.insert("segmentsBefore".into(), json!(selected.len()));
    Ok(Plan { report, fragments: serde_json::to_value(ds.fragments().as_ref())?, batch })
}

/// `append_batch`: build the batch's segment uncommitted, check the staged
/// partition parameters, then commit it beside the existing segments.
async fn append_batch(
    ds: &mut Dataset,
    root: &Path,
    batch: &[u32],
    details: &Map<String, Value>,
    format_version: i32,
    verify: impl Fn() -> futures::future::BoxFuture<'static, Result<()>>,
) -> Result<()> {
    let mut parameters = details.clone();
    parameters.insert("format_version".into(), json!(format_version));
    parameters.insert("memory_limit".into(), json!(128));
    parameters.insert("num_workers".into(), json!(1));
    let params = ScalarIndexParams::new("inverted".into()).with_params(&Value::Object(parameters));
    let segment = ds
        .create_index_builder(&["content"], IndexType::Inverted, &params)
        .name(INDEX.to_string())
        .replace(true)
        .fragments(batch.to_vec())
        .execute_uncommitted()
        .await?;
    let files = segment.files.clone().unwrap_or_default();
    let staged: Vec<&str> = files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| {
            let parts: Vec<&str> = p.split('/').collect();
            parts.len() == 2 && parts[0] == "staging" && parts[1].starts_with("part_") && parts[1].ends_with("_metadata.lance")
        })
        .collect();
    let mut expected = details.clone();
    expected.remove("document_granularity");
    let got: BTreeSet<u32> = segment.fragment_bitmap.as_ref().map(|b| b.iter().collect()).unwrap_or_default();
    ensure!(
        got == batch.iter().copied().collect::<BTreeSet<_>>() && !staged.is_empty() && files.len() <= host::MAX_FILES,
        "verification-new-index"
    );
    for file in staged {
        ensure!(stored_index_config(ds, root, &segment.uuid.to_string(), file).await? == expected, "verification-new-index");
    }
    verify().await?;
    ds.commit_existing_index_segments(INDEX, "content", vec![segment]).await?;
    Ok(())
}

fn fingerprint(fragments: &Value, indices: &[IndexMetadata], schema: &str, tags: &BTreeMap<String, Value>) -> String {
    let mut idx: Vec<String> = indices.iter().map(index_text).collect();
    idx.sort();
    let text = json!([fragments, idx, schema, tags]).to_string();
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `fts.py` run, with the parent's admission step in `admit`.
async fn run_native(
    root: &Path,
    store: &Path,
    expected: u64,
    run: bool,
    owner: &ExclusiveCheck,
    admit: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    ensure!(
        root.is_absolute() && root.is_dir() && root.file_name().is_some_and(|n| n == "chunks.lance") && host::realpath(root)? == root,
        "table"
    );
    owner.verify(store)?;
    let before_files = host::inventory(root)?;
    let mut ds = open(root, None).await?;
    ensure!(ds.version().version == expected && ds.latest_version_id().await? == expected, "version");
    let config: BTreeMap<String, String> = ds.config().clone().into_iter().collect();
    // A commit can run a manifest-configured retention hook; refuse it.
    ensure!(!config.keys().any(|k| k.starts_with("lance.auto_cleanup.")), "automatic-cleanup");
    let (details, format_version) = index_config(&ds, root).await?;
    let (before_indices, selected) = indices(&ds).await?;
    let plan = prepare(&ds, &before_indices, &selected).await?;
    let schema = format!("{:?}", ds.schema());
    let tags = tag_versions(&ds).await?;
    let fp = fingerprint(&plan.fragments, &before_indices, &schema, &tags);
    ensure!(host::available_disk_bytes(root).is_some_and(|f| f >= MAX_GROWTH + DISK_MARGIN), "disk");
    admit()?;
    ensure!(owner.verify(store).is_ok() && ds.latest_version_id().await? == expected, "ownership-or-version");
    let started = Instant::now();
    let batch_rows = plan.report["batchRows"].as_u64().unwrap_or(0);
    let unindexed = plan.report["unindexedRows"].as_u64().unwrap_or(0);
    let changed = run && batch_rows > 0;
    if changed {
        let head = open(root, None).await?;
        let store_owned = store.to_path_buf();
        let owner_owned = owner.clone();
        let verify = move || {
            let head = head.clone();
            let store = store_owned.clone();
            let owner = owner_owned.clone();
            Box::pin(async move {
                ensure!(
                    owner.verify(&store).is_ok() && head.latest_version_id().await? == expected,
                    "ownership-or-version"
                );
                Ok(())
            }) as futures::future::BoxFuture<'static, Result<()>>
        };
        append_batch(&mut ds, root, &plan.batch, &details, format_version, verify).await?;
    }
    let after = open(root, None).await?;
    let after_files = host::inventory(root)?;
    let (after_indices, after_selected) = indices(&after).await?;
    let old_texts: BTreeSet<String> = selected.iter().map(index_text).collect();
    let after_texts: BTreeSet<String> = after_selected.iter().map(index_text).collect();
    let old_uuids: BTreeSet<_> = selected.iter().map(|i| i.uuid).collect();
    let added: Vec<_> = after_selected.iter().filter(|i| !old_uuids.contains(&i.uuid)).collect();
    let others = |v: &[IndexMetadata]| -> BTreeSet<String> { v.iter().filter(|i| i.name != INDEX).map(index_text).collect() };
    let checks: [(&str, bool); 11] = [
        ("head", after.version().version == expected + u64::from(changed) && after.latest_version_id().await? == after.version().version),
        ("fragments", serde_json::to_value(after.fragments().as_ref())? == plan.fragments),
        ("schema", format!("{:?}", after.schema()) == schema),
        ("config", after.config().clone().into_iter().collect::<BTreeMap<_, _>>() == config),
        ("tags", tag_versions(&after).await? == tags),
        ("rows", Some(after.count_rows(None).await? as u64) == plan.report["rows"].as_u64()),
        (
            "files",
            before_files.iter().filter(|(k, _)| k.starts_with("data/") || k.starts_with("_indices/") || k.starts_with("_deletions/")).all(|(k, v)| after_files.get(k) == Some(v)),
        ),
        ("other-index", others(&after_indices) == others(&before_indices)),
        ("old-index", old_texts.is_subset(&after_texts)),
        (
            "new-index",
            after_selected.len() == selected.len() + usize::from(changed)
                && (!changed
                    || (added.len() == 1
                        && added[0].fragment_bitmap.as_ref().map(|b| b.iter().collect::<BTreeSet<_>>()) == Some(plan.batch.iter().copied().collect())))
                && index_config(&after, root).await?.0 == details,
        ),
        ("owner", owner.verify(store).is_ok()),
    ];
    for (name, passed) in checks {
        ensure!(passed, "verification-{name}");
    }
    let remaining = unindexed_rows(&after).await?;
    ensure!(remaining == unindexed - if run { batch_rows } else { 0 }, "verification");
    let growth: u64 = after_files.iter().filter(|(k, _)| !before_files.contains_key(*k)).map(|(_, v)| v.0).sum();
    ensure!(growth <= MAX_GROWTH, "growth");
    let mut out = Map::new();
    for (k, v) in [
        ("engine", json!("15.0.0")),
        ("index", json!(INDEX)),
        ("beforeVersion", json!(expected)),
        ("afterVersion", json!(after.version().version)),
        ("outcome", json!(if run { "completed" } else { "checked" })),
        ("dataRewritten", json!(false)),
        ("remainingRows", json!(remaining)),
        ("newFileBytes", json!(growth)),
        ("beforeFingerprint", json!(fp)),
        ("elapsedMs", json!(started.elapsed().as_millis() as u64)),
    ] {
        out.insert(k.into(), v);
    }
    out.extend(plan.report);
    Ok(Value::Object(out))
}

/// `runFtsRefresh` with the receipt; the parent's periodic check runs at
/// admission and again after the native step.
async fn run_refresh(table: &Path, request: &Request, lease: &StoreLease) -> Result<Value> {
    let store = table.parent().context("store")?.to_path_buf();
    let expected = request.expected_version.filter(|v| *v >= 1).context("FTS refresh requires a positive --expected-version")?;
    check(&store, None, false)?;
    let initial_swap = host::memory()?.1;
    // `withExclusiveUse` verifies before the work and after it; a failed
    // check after the work leaves the attempt uncertain, as Node's catch does.
    let owner = lease.check();
    owner.verify(&store)?;
    let previous = read_state(&store)?;
    if request.run && previous.as_ref().is_some_and(|p| p["outcome"] == "uncertain") {
        let id = previous.as_ref().unwrap()["attemptId"].as_str().unwrap_or("").to_string();
        ensure!(
            request.acknowledge_uncertain.as_deref() == Some(id.as_str()),
            "Inspect the interrupted attempt, then use --acknowledge-uncertain {id} before retry"
        );
    }
    let before_bytes = table_bytes(table)?;
    let attempt = std::cell::RefCell::new(None::<Value>);
    let admit = || -> Result<()> {
        check(&store, Some(initial_swap), true)?;
        if request.run {
            let mut a = json!({
                "schemaVersion": 1,
                "storeIdentity": host::identity_string(&store),
                "attemptId": uuid::Uuid::new_v4().to_string(),
                "expectedVersion": expected,
                "startedAt": now_ms(),
                "outcome": "running",
            });
            let prior = previous.as_ref().and_then(|p| {
                if p["outcome"] == "uncertain" { p.get("attemptId") } else { p.get("previousUncertainAttemptId") }
            });
            if let Some(prior) = prior.filter(|v| v.is_string()) {
                a["previousUncertainAttemptId"] = prior.clone();
            }
            write_state(&a)?;
            *attempt.borrow_mut() = Some(a);
        }
        Ok(())
    };
    let work = tokio::time::timeout(Duration::from_millis(MAX_MS), run_native(table, &store, expected, request.run, &owner, admit));
    let outcome = tokio::select! {
        r = work => r.unwrap_or_else(|_| Err(anyhow::anyhow!("FTS refresh timed out"))),
        () = interrupted(request.interruptible) => Err(anyhow::anyhow!("Cleanup cancelled")),
    }
    .and_then(|r| {
        check(&store, Some(initial_swap), true)?;
        ensure!(table_bytes(table)?.saturating_sub(before_bytes) <= MAX_GROWTH, "FTS refresh sampled disk growth exceeded limit");
        ensure!(valid_result(&r, expected, request.run), "Invalid FTS result; completion is uncertain");
        owner.verify(&store)?;
        Ok(r)
    });
    let attempt = attempt.into_inner();
    match outcome {
        Ok(result) => {
            if let Some(mut a) = attempt {
                a["outcome"] = json!("completed");
                a["finishedAt"] = json!(now_ms());
                a["result"] = result.clone();
                write_state(&a)?;
            }
            Ok(result)
        }
        Err(e) => {
            if let Some(mut a) = attempt {
                a["outcome"] = json!("uncertain");
                a["finishedAt"] = json!(now_ms());
                write_state(&a)?;
            }
            Err(e)
        }
    }
}

/// `refreshFtsStore`: status reads only the receipt; `--check` plans without
/// writing; `--run` appends one batch.
pub async fn refresh(store_dir: &Path, request: Request) -> Result<Value> {
    let table = local_table(&store_dir.join("chunks.lance"))?;
    let store = table.parent().context("store")?.to_path_buf();
    let state = read_state(&store)?;
    if !request.run && !request.check {
        return Ok(json!({"outcome": "status", "table": table, "state": state, "fullTableRewriting": "disabled"}));
    }
    ensure!(request.expected_version.is_some_and(|v| v >= 1), "FTS refresh requires a positive --expected-version");
    ensure!(!(request.run && request.check), "Choose either --check or --run");
    check(&store, None, false)?;
    // Taken before any setup so a live daemon refuses promptly.
    let mut lease = host::take_exclusive_lease(&store, 1000, Some("explicit-fts-refresh"))?;
    let result = run_refresh(&table, &request, &lease).await;
    lease.release()?;
    let result = result?;
    Ok(json!({
        "outcome": result["outcome"],
        "table": table,
        "result": result,
        "state": read_state(&store)?,
        "fullTableRewriting": "disabled",
    }))
}

/// The pending fragments and rows outside `content_idx`, read only.
pub async fn coverage(store_dir: &Path) -> Result<Value> {
    let table = local_table(&store_dir.join("chunks.lance"))?;
    let ds = open(&table, None).await?;
    let (_, selected) = indices(&ds).await?;
    let covered = covered(&selected);
    let pending: Vec<_> = ds.get_fragments().into_iter().filter(|f| !covered.contains(&(f.id() as u32))).collect();
    let mut physical = 0;
    for f in &pending {
        physical += f.physical_rows().await?;
    }
    Ok(json!({
        "version": ds.version().version,
        "versions": ds.versions().await?.len(),
        "rows": ds.count_rows(None).await?,
        "fragments": ds.fragments().len(),
        "segments": selected.len(),
        "pendingFragments": pending.len(),
        "pendingPhysicalRows": physical,
        "unindexedRows": unindexed_rows(&ds).await?,
    }))
}
