//! Diagnostic only. No ordinary writer currently proves exclusion, so even
//! a quiet snapshot cannot grant permission to enroll a source.
use super::metadata;
use anyhow::{Context, Result, ensure};
use arrow_array::{Array, cast::AsArray};
use arrow_schema::DataType;
use futures::TryStreamExt;
use lance::dataset::builder::DatasetBuilder;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

#[cfg(test)]
#[path = "enrollment/tests.rs"]
mod tests;

const USAGE: &str = "Usage: gmax storage private-preflight <source-root> [--json]";
const MAX_REGISTRY: u64 = 4 * 1024 * 1024;
const MAX_RETAINED_VERSIONS: usize = 4096;

// Preserve positive evidence across stores, including when another store is offline.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
enum Finding {
    NoneObserved,
    Unknown,
    Present,
}

impl Finding {
    fn observe(&mut self, result: Result<bool>) {
        *self = (*self).max(match result {
            Ok(true) => Self::Present,
            Ok(false) => Self::NoneObserved,
            Err(_) => Self::Unknown,
        });
    }

    fn label(self) -> &'static str {
        match self {
            Self::NoneObserved => "noneObserved",
            Self::Unknown => "unknown",
            Self::Present => "present",
        }
    }
}

struct Report {
    source: &'static str,
    stores: &'static str,
    registrations: Finding,
    rows: Finding,
    markers: Finding,
}

impl Report {
    fn unknown() -> Self {
        Self {
            source: "unavailable", stores: "unknown", registrations: Finding::Unknown,
            rows: Finding::Unknown, markers: Finding::Unknown,
        }
    }

    fn output(&self) -> Value {
        let blocked = self.source != "available" || self.stores == "overlap"
            || [self.registrations, self.rows, self.markers].contains(&Finding::Present);
        json!({
            "schemaVersion": 1,
            "state": if blocked { "blocked" } else { "unverified" },
            "canEnroll": false,
            "checks": {
                "source": self.source, "ordinaryStores": self.stores,
                "registrationOverlap": self.registrations.label(),
                "indexedRows": self.rows.label(), "writerMarkers": self.markers.label(),
                "writerExclusion": "unverified"
            }
        })
    }
}

struct Source {
    logical: PathBuf,
    physical: PathBuf,
    prior: Vec<PathBuf>,
}

impl Source {
    fn open(path: &Path) -> Result<Self> {
        let logical = std::path::absolute(path)?;
        valid_path(&logical)?;
        let physical = logical.canonicalize()?;
        let meta = fs::metadata(&physical)?;
        // SAFETY: identity getters have no arguments or memory effects.
        let uid = unsafe { libc::getuid() };
        ensure!(uid != 0 && uid == unsafe { libc::geteuid() } && meta.uid() == uid);
        ensure!(meta.is_dir() && physical.parent().is_some() && physical.to_str().is_some());
        super::ordinary(&logical)?;
        Ok(Self { logical, physical, prior: Vec::new() })
    }

    // Registered projects can also be children of the proposed source.
    // Rows are file paths, so only exact and descendant matches count.
    fn matches(&self, path: &Path, project: bool) -> Result<bool> {
        valid_path(path)?;
        let overlaps = |other: &Path| [&self.logical, &self.physical].into_iter()
            .chain(&self.prior).any(|root|
                other.starts_with(root) || (project && root.starts_with(other)));
        if overlaps(path) { return Ok(true) }
        // Removed files can retain rows. Resolve any surviving alias before
        // appending the missing suffix. A dangling link is not an absent path.
        let mut existing = path;
        while metadata(existing)?.is_none() {
            existing = existing.parent().context("missing ancestor")?;
        }
        let physical = existing.canonicalize()?;
        Ok(overlaps(&physical.join(path.strip_prefix(existing)?)))
    }
}

fn valid_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute() && path.to_str().is_some_and(|s| !s.contains('\0')));
    ensure!(!path.components().any(|c| matches!(c, Component::ParentDir)));
    Ok(())
}

fn registered(source: &Source, home: &Path) -> Result<bool> {
    let file = home.join("projects.json");
    super::ordinary(&file)?;
    let Some(meta) = metadata(&file)? else { return Ok(false) };
    ensure!(meta.is_file() && meta.len() <= MAX_REGISTRY);
    let mut bytes = Vec::new();
    fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?.take(MAX_REGISTRY + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len());
    // Check the root of every entry, regardless of which model or status it
    // reports. The diagnostic needs a complete roots projection.
    let entries: Vec<Value> = serde_json::from_slice(&bytes)?;
    for raw in entries {
        let root = raw.get("root").and_then(Value::as_str).context("invalid registry root")?;
        if source.matches(Path::new(root), true)? { return Ok(true) }
    }
    Ok(false)
}

// Never take a lease, clean stale markers, probe a PID or contact a daemon.
// daemon.lock itself is a persistent target. Its .lock directory is the lock.
fn writer_markers(home: &Path) -> Result<bool> {
    for name in ["LOCK", "daemon.pid", "daemon.sock", "daemon.lock.lock", "daemon.draining",
                 "projects.json.lock", "projects.json.tmp", "lancedb.lease.lock"] {
        if metadata(&home.join(name))?.is_some() { return Ok(true) }
    }
    let lease = home.join("lancedb.lease");
    let Some(meta) = metadata(&lease)? else { return Ok(false) };
    ensure!(meta.is_dir());
    for entry in fs::read_dir(lease)? {
        let entry = entry?;
        // This includes exclusive intent, unknown layouts, quarantined owners
        // and in-progress writes. Only known empty containers are innocuous.
        if !matches!(entry.file_name().to_str(), Some("readers" | "quarantine"))
            || !entry.file_type()?.is_dir() || fs::read_dir(entry.path())?.next().transpose()?.is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn indexed(source: &Source, home: &Path, retained: bool) -> Result<bool> {
    let dir = home.join("lancedb");
    super::lance(&dir)?;
    let Some(meta) = metadata(&dir)? else { return Ok(false) };
    ensure!(meta.is_dir());
    let table = dir.join("chunks.lance");
    let Some(meta) = metadata(&table)? else {
        ensure!(fs::read_dir(dir)?.next().transpose()?.is_none());
        return Ok(false);
    };
    ensure!(meta.is_dir());
    // Open the existing dataset directly. No connect/create, schema upgrade,
    // maintenance, content projection, filtering by registry or query logging.
    const CACHE_BYTES: usize = 8 * 1024 * 1024;
    let ds = DatasetBuilder::from_uri(table.to_str().context("invalid path")?)
        .with_index_cache_size_bytes(CACHE_BYTES)
        .with_metadata_cache_size_bytes(CACHE_BYTES)
        .load().await?;
    if retained {
        return historical_paths(source, &ds, &table).await;
    }
    let found = scan_paths(source, &ds).await?;
    ensure!(found || ds.latest_version_id().await? == ds.version_id());
    Ok(found)
}

async fn scan_paths(source: &Source, ds: &lance::Dataset) -> Result<bool> {
    let mut scan = ds.scan();
    scan.project(&["path"])?.batch_size(256).batch_readahead(1);
    let mut stream = scan.try_into_stream().await?;
    let mut previous = None;
    while let Some(batch) = stream.try_next().await? {
        let column = batch.column_by_name("path").context("missing path")?;
        for i in 0..batch.num_rows() {
            ensure!(!column.is_null(i), "invalid path");
            let path = match column.data_type() {
                DataType::Utf8 => column.as_string::<i32>().value(i),
                DataType::LargeUtf8 => column.as_string::<i64>().value(i),
                _ => anyhow::bail!("invalid path"),
            };
            if previous.as_deref() == Some(path) { continue }
            if source.matches(Path::new(path), false)? { return Ok(true) }
            previous = Some(path.to_owned());
        }
    }
    Ok(false)
}

fn retained_manifest_numbers(table: &Path) -> Result<BTreeSet<u64>> {
    let directory = table.join("_versions");
    ensure!(metadata(&directory)?.is_some_and(|info| info.is_dir()));
    let mut numbers = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        ensure!(entry.file_type()?.is_file());
        let info = entry.metadata()?;
        ensure!(info.nlink() == 1);
        let name = entry.file_name();
        let name = name.to_str().context("invalid version entry")?;
        if name == "latest_version_hint.json" {
            ensure!((1..=4096).contains(&info.len()));
            continue;
        }
        // Lance V1 uses bare decimal numbers. V2 uses reversed, 20-digit
        // decimal numbers. Unknown, staged and detached versions block a
        // negative finding even if the SDK would omit them from its listing.
        let digits = name.strip_suffix(".manifest").context("unknown version entry")?;
        ensure!(!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()));
        let number = digits.parse::<u64>()?;
        let version = if digits.len() == 20 {
            u64::MAX - number
        } else {
            ensure!(!digits.starts_with('0'));
            number
        };
        ensure!((1..=i64::MAX as u64).contains(&version));
        ensure!(numbers.len() < MAX_RETAINED_VERSIONS && numbers.insert(version));
    }
    ensure!(!numbers.is_empty());
    Ok(numbers)
}

async fn historical_paths(source: &Source, ds: &lance::Dataset, table: &Path) -> Result<bool> {
    let manifests = retained_manifest_numbers(table)?;
    let versions = ds.versions_with_options(0, Some(MAX_RETAINED_VERSIONS + 1), true).await?;
    ensure!(versions.len() == manifests.len());
    ensure!(versions.iter().map(|version| version.version).collect::<BTreeSet<_>>() == manifests);
    ensure!(versions.first().is_some_and(|version| version.version == ds.version_id()));
    ensure!(ds.list_detached_manifests().await?.is_empty() && ds.list_branches().await?.is_empty());

    let mut covered_files = BTreeSet::new();
    for version in versions {
        let snapshot = ds.checkout_version(version.version).await?;
        ensure!(snapshot.version_id() == version.version);
        for fragment in snapshot.fragments().iter() {
            ensure!(fragment.overlays.is_empty());
            for file in &fragment.files {
                let name = Path::new(&file.path);
                ensure!(file.base_id.is_none() && name.file_name() == Some(name.as_os_str()));
                // A later snapshot can hide rows in an unchanged physical
                // fragment. Require a retained, undeleted view of every file.
                if fragment.deletion_file.is_none() {
                    covered_files.insert(name.to_owned());
                }
            }
        }
        if scan_paths(source, &snapshot).await? {
            return Ok(true);
        }
    }
    let mut data_files = BTreeSet::new();
    let data = table.join("data");
    if metadata(&data)?.is_some() {
        for entry in fs::read_dir(data)? {
            let entry = entry?;
            ensure!(entry.file_type()?.is_file());
            data_files.insert(PathBuf::from(entry.file_name()));
        }
    }
    ensure!(covered_files == data_files);
    ensure!(ds.latest_version_id().await? == ds.version_id());
    Ok(false)
}

fn ordinary_home(home: &Path) -> Result<()> {
    valid_path(home)?;
    super::ordinary(home)?;
    ensure!(home.is_dir() && home.canonicalize()? == home);
    Ok(())
}

fn routes_for(source: &Source, primary: &Path) -> Result<Vec<super::Route>> {
    ensure!(!source.matches(primary, true)?);
    ordinary_home(primary)?;
    super::routes(&primary.join("stores.json"))
}

// Older installations could leave a complete index inside the checkout.
// Do not open it, even when it has no remaining project registration.
fn legacy_store(root: &Path) -> Result<bool> {
    let local = root.join(".gmax");
    let Some(meta) = metadata(&local)? else { return Ok(false) };
    ensure!(meta.is_dir());
    Ok(metadata(&local.join("lancedb"))?.is_some())
}

async fn inspect(root: &Path, primary: &Path, selected: Option<&Path>) -> Value {
    let mut out = Report::unknown();
    let Ok(source) = Source::open(root) else { return out.output() };
    out.source = "available";
    let mut homes = BTreeSet::from([primary.to_owned()]);
    if let Some(home) = selected { homes.insert(home.to_owned()); }
    if let Ok(routes) = routes_for(&source, primary) {
        homes.extend(routes.into_iter().map(|r| PathBuf::from(r.home)));
        match legacy_store(&source.physical) {
            Ok(false) => {
                out.stores = "inspected";
                out.registrations = Finding::NoneObserved;
                out.rows = Finding::NoneObserved;
                out.markers = Finding::NoneObserved;
            }
            Ok(true) => out.stores = "overlap",
            Err(_) => {}
        }
    }
    for home in homes {
        let overlap = source.matches(&home, true);
        if !matches!(overlap, Ok(false)) || ordinary_home(&home).is_err() {
            if matches!(overlap, Ok(true)) {
                out.stores = "overlap";
            } else if out.stores != "overlap" {
                out.stores = "unknown";
            }
            out.registrations = out.registrations.max(Finding::Unknown);
            out.rows = out.rows.max(Finding::Unknown);
            out.markers = out.markers.max(Finding::Unknown);
            continue;
        }
        let before = writer_markers(&home);
        let quiet = matches!(before, Ok(false));
        out.markers.observe(before);
        out.registrations.observe(registered(&source, &home));
        if quiet {
            out.rows.observe(indexed(&source, &home, false).await);
        } else {
            out.rows = out.rows.max(Finding::Unknown);
        }
        let after = writer_markers(&home);
        if !quiet || !matches!(after, Ok(false)) {
            out.rows = out.rows.max(Finding::Unknown);
            out.registrations = out.registrations.max(Finding::Unknown);
        }
        out.markers.observe(after);
    }
    out.output()
}

// Only the separately installed scanner exposes this mode. The running
// owner controller supplies its already pinned store and source locations.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ControllerRequest {
    source: PathBuf,
    spellings: Vec<PathBuf>,
    homes: Vec<PathBuf>,
}

async fn inspect_controller(request: ControllerRequest) -> Result<Value> {
    let ControllerRequest { source, spellings, homes } = request;
    valid_path(&source)?;
    let physical = source.canonicalize()?;
    ensure!(source == physical && source.is_dir() && source.parent().is_some());
    ensure!(spellings.len() <= 16 && (1..=256).contains(&homes.len()));
    for spelling in &spellings {
        valid_path(spelling)?;
        ensure!(spelling.parent().is_some());
    }
    let source = Source { logical: source, physical, prior: spellings };
    ensure!(!legacy_store(&source.physical)?);
    let mut out = Report {
        source: "available", stores: "inspected", registrations: Finding::NoneObserved,
        rows: Finding::NoneObserved, markers: Finding::NoneObserved,
    };
    let unique: BTreeSet<_> = homes.iter().collect();
    ensure!(unique.len() == homes.len());
    for home in homes {
        ensure!(!source.matches(&home, true)?);
        ordinary_home(&home)?;
        let before = writer_markers(&home);
        let quiet = matches!(before, Ok(false));
        out.markers.observe(before);
        out.registrations.observe(registered(&source, &home));
        if quiet {
            out.rows.observe(indexed(&source, &home, true).await);
        } else {
            out.rows = out.rows.max(Finding::Unknown);
        }
        let after = writer_markers(&home);
        if !matches!(after, Ok(false)) {
            out.rows = out.rows.max(Finding::Unknown);
        }
        out.markers.observe(after);
    }
    Ok(out.output())
}

pub(super) fn run_controller() -> i32 {
    const MAX_REQUEST: u64 = 1024 * 1024;
    // SAFETY: identity getters have no preconditions.
    if unsafe { libc::getuid() != 0 || libc::geteuid() != 0 } {
        return 2;
    }
    let result = (|| -> Result<Value> {
        let mut input = Vec::new();
        std::io::stdin().take(MAX_REQUEST + 1).read_to_end(&mut input)?;
        ensure!(input.len() as u64 <= MAX_REQUEST);
        let request = serde_json::from_slice(&input)?;
        tokio::runtime::Builder::new_current_thread().enable_all().build()?
            .block_on(inspect_controller(request))
    })();
    println!("{}", result.unwrap_or_else(|_| Report::unknown().output()));
    1
}

pub(super) fn run(args: &[String]) -> i32 {
    let (root, as_json) = match args {
        [a] if a == "--help" || a == "-h" => {
            println!("{USAGE}\nInspect disposable sources and ordinary stores. Enrollment remains disabled.");
            return 0;
        }
        [root] => (root, false),
        [root, flag] if flag == "--json" => (root, true),
        _ => { eprintln!("{USAGE}"); return 2 }
    };
    if root.is_empty() || root.starts_with('-') { eprintln!("{USAGE}"); return 2 }
    let selected = std::env::var_os("GMAX_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    let report = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt.block_on(inspect(Path::new(root), &crate::cli::home::shared_root(), selected.as_deref())),
        Err(_) => Report::unknown().output(),
    };
    if as_json {
        println!("{report}");
    } else {
        println!("Private enrollment refused.");
        for (name, state) in report["checks"].as_object().unwrap() {
            println!("  {name}  {}", state.as_str().unwrap());
        }
        println!("A snapshot cannot rule out an older writer or prevent new writes.");
    }
    1
}
