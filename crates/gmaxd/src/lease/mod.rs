//! The store lease, ported from `src/lib/store/store-lease.ts` so a Node
//! process and gmaxd see each other's leases.
//!
//! Layout beside a store `<dir>`: `<dir>.lease/readers/<nonce>.json`, one per
//! shared owner; `<dir>.lease/exclusive-intent/owner.json`, the one exclusive
//! owner; `<dir>.lease/quarantine/` for unreadable reader markers moved aside;
//! and the intent lock `<dir>.lease.lock` (`lock.rs`). Each owner file is
//! `JSON.stringify(owner)` plus a newline, mode 0600, landed by rename from
//! `<file>.<nonce>.tmp`.
//!
//! Not ported: `claim`/`relinquish` (they tie a lease to one JS object) and
//! `pinExclusiveHelper` (gmaxd runs maintenance in process, with no helper
//! child to register). Waits block the calling thread at `poll_ms` steps, and
//! an `abort` flag stands for the `AbortSignal`.

pub mod cli;
pub mod lock;
pub mod probe;
#[cfg(test)]
mod tests;

use anyhow::{Result, bail};
use probe::{ProbeDeps, ProbeResult};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use crate::sys::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const INVALID_MARKER_GRACE_MS: i64 = 60_000;
const OWNER_FILE_MAX: u64 = 16 * 1024;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Helper {
    pub pid: f64,
    pub process_start: String,
}

/// `StoreLeaseOwner`. `pid` and `acquired_at` are JS numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Owner {
    pub pid: f64,
    pub process_start: String,
    pub nonce: String,
    pub role: String,
    pub acquired_at: f64,
    pub active_helper: Option<Helper>,
}

fn js_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::Null)
    }
}

impl Owner {
    /// `JSON.stringify(owner)` in the key order Node builds the object with.
    pub fn to_json(&self) -> String {
        let mut m = Map::new();
        m.insert("pid".into(), js_number(self.pid));
        m.insert("processStart".into(), Value::from(self.process_start.clone()));
        m.insert("nonce".into(), Value::from(self.nonce.clone()));
        m.insert("role".into(), Value::from(self.role.clone()));
        m.insert("acquiredAt".into(), js_number(self.acquired_at));
        if let Some(h) = &self.active_helper {
            let mut hm = Map::new();
            hm.insert("pid".into(), js_number(h.pid));
            hm.insert("processStart".into(), Value::from(h.process_start.clone()));
            m.insert("activeHelper".into(), Value::Object(hm));
        }
        Value::Object(m).to_string()
    }

    /// `readOwner`'s shape check on a parsed value, with JS `typeof` rules.
    pub fn from_value(v: &Value) -> Option<Owner> {
        let o = v.as_object()?;
        let num = |k: &str| o.get(k).and_then(Value::as_f64);
        let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
        let active_helper = match o.get("activeHelper") {
            None => None,
            Some(h) => {
                let pid = h.get("pid").and_then(Value::as_f64).filter(|p| is_safe_integer(*p) && *p > 0.0)?;
                let process_start = h.get("processStart").and_then(Value::as_str).filter(|s| !s.is_empty())?;
                Some(Helper { pid, process_start: process_start.to_string() })
            }
        };
        Some(Owner {
            pid: num("pid")?,
            process_start: text("processStart")?,
            nonce: text("nonce")?,
            role: text("role")?,
            acquired_at: num("acquiredAt")?,
            active_helper,
        })
    }
}

fn is_safe_integer(n: f64) -> bool {
    n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0
}

/// `StoreLeasePaths`.
#[derive(Debug, Clone, PartialEq)]
pub struct Paths {
    pub root: PathBuf,
    pub readers_dir: PathBuf,
    pub intent_dir: PathBuf,
    pub intent_owner_file: PathBuf,
}

/// `storeLeasePaths`: `${path.resolve(storeDir)}.lease`.
pub fn lease_paths(store_dir: &Path) -> Paths {
    let root = PathBuf::from(format!("{}.lease", crate::paths::resolve(".", &store_dir.to_string_lossy())));
    let intent_dir = root.join("exclusive-intent");
    Paths { readers_dir: root.join("readers"), intent_owner_file: intent_dir.join("owner.json"), intent_dir, root }
}

pub fn has_store_exclusive_intent(store_dir: &Path) -> bool {
    lease_paths(store_dir).intent_dir.exists()
}

/// `StoreLeaseTimeoutError`.
#[derive(Debug)]
pub struct TimeoutError {
    pub message: String,
    pub blockers: Vec<Owner>,
}

impl std::fmt::Display for TimeoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TimeoutError {}

#[derive(Debug)]
pub struct AbortError;

impl std::fmt::Display for AbortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Aborted")
    }
}

impl std::error::Error for AbortError {}

/// `StoreLeaseOptions`.
pub struct Options {
    pub store_dir: PathBuf,
    pub timeout_ms: i64,
    pub poll_ms: u64,
    pub abort: Option<Arc<AtomicBool>>,
    pub pid: Option<f64>,
    pub process_start: Option<String>,
    pub nonce: Option<String>,
    pub role: Option<String>,
    pub ignore_nonces: HashSet<String>,
    pub probe: Option<Arc<ProbeDeps>>,
}

impl Options {
    pub fn new(store_dir: impl Into<PathBuf>) -> Self {
        Options {
            store_dir: store_dir.into(),
            timeout_ms: 10_000,
            poll_ms: 50,
            abort: None,
            pid: None,
            process_start: None,
            nonce: None,
            role: None,
            ignore_nonces: HashSet::new(),
            probe: None,
        }
    }

    pub fn timeout_ms(mut self, ms: i64) -> Self {
        self.timeout_ms = ms;
        self
    }

    pub fn role(mut self, role: &str) -> Self {
        self.role = Some(role.to_string());
        self
    }
}

struct Context {
    owner: Owner,
    paths: Paths,
    deadline: i64,
    poll_ms: u64,
    abort: Option<Arc<AtomicBool>>,
    ignore_nonces: HashSet<String>,
    probe: Arc<ProbeDeps>,
}

impl Context {
    fn new(options: Options) -> Result<Context> {
        crate::storage::lance(&options.store_dir)?;
        crate::storage::ordinary(lease_paths(&options.store_dir).root)?;
        let pid = options.pid.unwrap_or(std::process::id() as f64);
        let nonce = options.nonce.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if nonce.is_empty() || !nonce.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-') {
            bail!("Store lease nonce contains invalid characters");
        }
        let owner = Owner {
            pid,
            process_start: options.process_start.unwrap_or_else(|| probe::current_process_start(pid)),
            nonce,
            role: options.role.unwrap_or_else(|| "gmaxd".to_string()),
            acquired_at: now_ms() as f64,
            active_helper: None,
        };
        Ok(Context {
            owner,
            paths: lease_paths(&options.store_dir),
            deadline: now_ms() + options.timeout_ms,
            poll_ms: options.poll_ms,
            abort: options.abort,
            ignore_nonces: options.ignore_nonces,
            probe: options.probe.unwrap_or_else(|| Arc::new(probe::default_deps())),
        })
    }

    fn check_abort(&self) -> Result<()> {
        if self.abort.as_ref().is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err(AbortError.into());
        }
        Ok(())
    }

    /// `delay(pollMs, signal)`, woken early by the abort flag.
    fn delay(&self) -> Result<()> {
        self.check_abort()?;
        let end = std::time::Instant::now() + Duration::from_millis(self.poll_ms);
        while std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(self.poll_ms.clamp(1, 10)));
            self.check_abort()?;
        }
        Ok(())
    }
}

fn read_owner(path: &Path) -> Option<Owner> {
    let text = fs::read_to_string(path).ok()?;
    Owner::from_value(&serde_json::from_str(&text).ok()?)
}

/// `writeOwnerAtomic`: exclusive create of `<file>.<nonce>.tmp` at 0600,
/// rename over the target; `durable` syncs the file and its folder.
/// `writeOwnerAtomic`. A failed `open` or `rename` reads as Node's error
/// and still downcasts to its `io::Error`, so the errno checks keep working.
fn write_owner_atomic(path: &Path, owner: &Owner, durable: bool) -> Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".{}.tmp", owner.nonce));
    let temp = PathBuf::from(temp);
    {
        let mut file =
            fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp).map_err(|e| node_error(e, "open", &temp, None))?;
        file.write_all(format!("{}\n", owner.to_json()).as_bytes())?;
        if durable {
            file.sync_all()?;
        }
    }
    fs::rename(&temp, path).map_err(|e| node_error(e, "rename", &temp, Some(path)))?;
    if durable {
        fs::File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
    }
    Ok(())
}

/// `e` with Node's `fs` error text as its message.
fn node_error(e: io::Error, syscall: &str, path: &Path, dest: Option<&Path>) -> anyhow::Error {
    let dest = dest.map(|d| d.to_string_lossy().into_owned());
    let text = crate::cli::out::node_fs_error(&e, syscall, &path.to_string_lossy(), dest.as_deref());
    anyhow::Error::new(e).context(text)
}

fn rm_force(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn rm_rf(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Shared,
    Exclusive,
}

/// `StoreLease`. Dropping one without `release` leaves its files, as a
/// crashed Node process does; the next owner's probe clears them.
pub struct StoreLease {
    pub mode: Mode,
    pub owner: Owner,
    marker_path: PathBuf,
    paths: Paths,
    store_dir: PathBuf,
    released: bool,
    probe: Arc<ProbeDeps>,
}

/// `fs.mkdirSync(dir, {recursive: true})`, its error worded as Node's.
fn make_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|e| anyhow::anyhow!(crate::cli::out::node_fs_error(&e, "mkdir", &dir.to_string_lossy(), None)))
}

impl StoreLease {
    pub fn acquire_shared(options: Options) -> Result<StoreLease> {
        let store_dir = options.store_dir.clone();
        let ctx = Context::new(options)?;
        make_dir(&ctx.paths.readers_dir)?;
        let marker = ctx.paths.readers_dir.join(format!("{}.json", ctx.owner.nonce));
        while now_ms() <= ctx.deadline {
            ctx.check_abort()?;
            with_intent_lock(&ctx.paths, || remove_stale_intent(&ctx))?;
            if !ctx.paths.intent_dir.exists() {
                write_owner_atomic(&marker, &ctx.owner, false)?;
                if !ctx.paths.intent_dir.exists() {
                    return Ok(StoreLease::new(Mode::Shared, ctx, marker, store_dir));
                }
                rm_force(&marker)?;
            }
            ctx.delay()?;
        }
        Err(TimeoutError {
            message: "Timed out waiting for exclusive store intent to clear".into(),
            blockers: intent_blockers(&ctx.paths),
        }
        .into())
    }

    pub fn acquire_exclusive(options: Options) -> Result<StoreLease> {
        let store_dir = options.store_dir.clone();
        let ctx = Context::new(options)?;
        make_dir(&ctx.paths.readers_dir)?;
        let mut owns_intent = false;
        let result = (|| -> Result<()> {
            while now_ms() <= ctx.deadline {
                ctx.check_abort()?;
                with_intent_lock(&ctx.paths, || {
                    remove_stale_intent(&ctx)?;
                    if ctx.paths.intent_dir.exists() {
                        return Ok(());
                    }
                    let mut temp = ctx.paths.intent_dir.as_os_str().to_owned();
                    temp.push(format!(".{}.tmp", ctx.owner.nonce));
                    let temp = PathBuf::from(temp);
                    let made = (|| -> Result<()> {
                        fs::create_dir(&temp).map_err(|e| node_error(e, "mkdir", &temp, None))?;
                        write_owner_atomic(&temp.join("owner.json"), &ctx.owner, false)?;
                        fs::rename(&temp, &ctx.paths.intent_dir).map_err(|e| node_error(e, "rename", &temp, Some(&ctx.paths.intent_dir)))
                    })();
                    let cleaned = rm_rf(&temp);
                    made?;
                    owns_intent = true;
                    Ok(cleaned?)
                })?;
                if owns_intent {
                    break;
                }
                ctx.delay()?;
            }
            if !owns_intent {
                return Err(TimeoutError {
                    message: "Timed out waiting to acquire exclusive store intent".into(),
                    blockers: intent_blockers(&ctx.paths),
                }
                .into());
            }
            while now_ms() <= ctx.deadline {
                ctx.check_abort()?;
                if live_readers(&ctx).is_empty() {
                    if read_owner(&ctx.paths.intent_owner_file).map(|o| o.nonce) != Some(ctx.owner.nonce.clone()) {
                        bail!("Exclusive store lease ownership was lost");
                    }
                    return Ok(());
                }
                ctx.delay()?;
            }
            Err(TimeoutError {
                message: "Timed out waiting for shared store owners to close".into(),
                blockers: live_readers(&ctx),
            }
            .into())
        })();
        match result {
            Ok(()) => {
                let marker = ctx.paths.intent_dir.clone();
                Ok(StoreLease::new(Mode::Exclusive, ctx, marker, store_dir))
            }
            Err(error) => {
                if owns_intent {
                    release_intent_with_retry(&ctx.paths, &ctx.owner, 1_000, ctx.poll_ms)?;
                }
                Err(error)
            }
        }
    }

    fn new(mode: Mode, ctx: Context, marker_path: PathBuf, store_dir: PathBuf) -> StoreLease {
        StoreLease { mode, owner: ctx.owner, marker_path, paths: ctx.paths, store_dir, released: false, probe: ctx.probe }
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn released(&self) -> bool {
        self.released
    }

    /// `release({ timeoutMs, pollMs })`, defaults 1000 and 10 for exclusive.
    pub fn release(&mut self) -> Result<()> {
        self.release_with(1_000, 10)
    }

    pub fn release_with(&mut self, timeout_ms: i64, poll_ms: u64) -> Result<()> {
        if self.released {
            return Ok(());
        }
        match self.mode {
            Mode::Shared => {
                if read_owner(&self.marker_path).map(|o| o.nonce) == Some(self.owner.nonce.clone()) {
                    rm_force(&self.marker_path)?;
                }
            }
            Mode::Exclusive => release_intent_with_retry(&self.paths, &self.owner, timeout_ms, poll_ms)?,
        }
        self.released = true;
        Ok(())
    }

    /// The check `withExclusiveUse` runs before and after its operation, and
    /// the one `fts.py`/`prune.py` repeat through the operation.
    pub fn verify_exclusive(&self, store_dir: &Path) -> Result<()> {
        self.check().verify(store_dir)
    }

    /// A copy of what `verify_exclusive` reads, for checks made inside a
    /// task that cannot borrow the lease.
    pub fn check(&self) -> ExclusiveCheck {
        ExclusiveCheck {
            usable: self.mode == Mode::Exclusive && !self.released,
            owner: self.owner.clone(),
            paths: self.paths.clone(),
            store_dir: self.store_dir.clone(),
        }
    }

    /// `withExclusiveUse`: verified before and after the operation.
    pub async fn with_exclusive_use<T, F>(&self, store_dir: &Path, operation: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        self.verify_exclusive(store_dir)?;
        let result = operation.await?;
        self.verify_exclusive(store_dir)?;
        Ok(result)
    }

    /// `upgrade`: a new exclusive lease that ignores this shared marker, then
    /// this one released. The caller replaces its lease with the result.
    pub fn upgrade(&mut self, timeout_ms: i64, poll_ms: u64, abort: Option<Arc<AtomicBool>>) -> Result<StoreLease> {
        if self.mode != Mode::Shared {
            bail!("Only a shared store lease can be upgraded");
        }
        if self.released {
            bail!("Store lease has already been released");
        }
        let mut options = Options::new(self.store_dir.clone());
        options.timeout_ms = timeout_ms;
        options.poll_ms = poll_ms;
        options.abort = abort;
        options.pid = Some(self.owner.pid);
        options.process_start = Some(self.owner.process_start.clone());
        options.ignore_nonces = HashSet::from([self.owner.nonce.clone()]);
        options.probe = Some(self.probe.clone());
        let mut exclusive = StoreLease::acquire_exclusive(options)?;
        if let Err(error) = self.release() {
            exclusive.release()?;
            return Err(error);
        }
        Ok(exclusive)
    }

    /// `downgrade`: a shared marker written first, then the intent released,
    /// so the store never goes unowned.
    pub fn downgrade(&mut self, timeout_ms: i64, poll_ms: u64) -> Result<StoreLease> {
        if self.mode != Mode::Exclusive {
            bail!("Only an exclusive store lease can be downgraded");
        }
        if self.released {
            bail!("Store lease has already been released");
        }
        if read_owner(&self.paths.intent_owner_file).map(|o| o.nonce) != Some(self.owner.nonce.clone()) {
            bail!("Exclusive store lease ownership could not be verified");
        }
        let mut options = Options::new(self.store_dir.clone());
        options.timeout_ms = timeout_ms;
        options.poll_ms = poll_ms;
        options.pid = Some(self.owner.pid);
        options.process_start = Some(self.owner.process_start.clone());
        options.probe = Some(self.probe.clone());
        let store_dir = self.store_dir.clone();
        let ctx = Context::new(options)?;
        make_dir(&ctx.paths.readers_dir)?;
        let marker = ctx.paths.readers_dir.join(format!("{}.json", ctx.owner.nonce));
        write_owner_atomic(&marker, &ctx.owner, false)?;
        let result = (|| -> Result<()> {
            if read_owner(&self.paths.intent_owner_file).map(|o| o.nonce) != Some(self.owner.nonce.clone()) {
                bail!("Exclusive store lease ownership changed during downgrade");
            }
            loop {
                let released = with_intent_lock(&ctx.paths, || release_intent(&self.paths, &self.owner))?;
                if released.is_some() {
                    return Ok(());
                }
                if now_ms() > ctx.deadline {
                    bail!("Timed out waiting to release exclusive store intent during downgrade");
                }
                ctx.delay()?;
            }
        })();
        match result {
            Ok(()) => {
                self.released = true;
                Ok(StoreLease::new(Mode::Shared, ctx, marker, store_dir))
            }
            Err(error) => {
                rm_force(&marker)?;
                Err(error)
            }
        }
    }
}

/// `withExclusiveUse`'s `verify`: an unreleased exclusive lease on this
/// store, its owner file a small regular file naming this owner (nonce, pid
/// and start time), and no reader marker at all, live or not.
#[derive(Clone)]
pub struct ExclusiveCheck {
    usable: bool,
    owner: Owner,
    paths: Paths,
    store_dir: PathBuf,
}

impl ExclusiveCheck {
    pub fn verify(&self, store_dir: &Path) -> Result<()> {
        if !self.usable {
            bail!("Pruning requires an unreleased exclusive store lease");
        }
        if fs::canonicalize(store_dir)? != fs::canonicalize(&self.store_dir)? {
            bail!("Exclusive store lease belongs to a different store");
        }
        let stat = fs::symlink_metadata(&self.paths.intent_owner_file)?;
        if !stat.is_file() || stat.len() > OWNER_FILE_MAX {
            bail!("Exclusive store lease owner is unverified or oversized");
        }
        let current = read_owner(&self.paths.intent_owner_file);
        if !current.is_some_and(|c| {
            c.nonce == self.owner.nonce && c.pid == self.owner.pid && c.process_start == self.owner.process_start
        }) {
            bail!("Exclusive store lease ownership could not be verified");
        }
        for entry in fs::read_dir(&self.paths.readers_dir)? {
            if entry?.file_name().to_string_lossy().ends_with(".json") {
                bail!("Pruning requires all shared store owners to close");
            }
        }
        Ok(())
    }
}

fn with_intent_lock<T>(paths: &Paths, f: impl FnOnce() -> Result<T>) -> Result<Option<T>> {
    let mut inner: Option<anyhow::Error> = None;
    let out = lock::with_lock(&paths.root, || match f() {
        Ok(v) => Ok(Some(v)),
        Err(e) => {
            inner = Some(e);
            Ok(None)
        }
    })?;
    if let Some(e) = inner {
        return Err(e);
    }
    Ok(out.flatten())
}

/// `removeStaleIntent`: an intent whose owner is dead or reused goes.
fn remove_stale_intent(ctx: &Context) -> Result<()> {
    if !ctx.paths.intent_dir.exists() {
        return Ok(());
    }
    let Some(owner) = read_owner(&ctx.paths.intent_owner_file) else { return Ok(()) };
    if matches!(probe::probe_owner(&owner, &ctx.probe), ProbeResult::Dead | ProbeResult::Reused) {
        release_intent(&ctx.paths, &owner)?;
    }
    Ok(())
}

/// `releaseIntent` with the lock held: removes the intent only while it
/// still names `owner`.
fn release_intent(paths: &Paths, owner: &Owner) -> Result<()> {
    if read_owner(&paths.intent_owner_file).map(|o| o.nonce) == Some(owner.nonce.clone()) {
        rm_rf(&paths.intent_dir)?;
    }
    Ok(())
}

fn release_intent_with_retry(paths: &Paths, owner: &Owner, timeout_ms: i64, poll_ms: u64) -> Result<()> {
    let deadline = now_ms() + timeout_ms;
    while with_intent_lock(paths, || release_intent(paths, owner))?.is_none() {
        if now_ms() > deadline {
            bail!("Timed out waiting to release exclusive store intent");
        }
        std::thread::sleep(Duration::from_millis(poll_ms));
    }
    Ok(())
}

fn intent_blockers(paths: &Paths) -> Vec<Owner> {
    read_owner(&paths.intent_owner_file).into_iter().collect()
}

/// `liveReaders`: every entry in `readers/` is a marker; dead and reused
/// owners' markers are removed, unreadable ones are blockers until the grace
/// window has passed and they are moved to `quarantine/`.
fn live_readers(ctx: &Context) -> Vec<Owner> {
    let Ok(entries) = fs::read_dir(&ctx.paths.readers_dir) else { return Vec::new() };
    let mut blockers = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let marker = ctx.paths.readers_dir.join(&name);
        let Some(owner) = read_owner(&marker) else {
            if quarantine_invalid_marker(ctx, &name, &marker) {
                continue;
            }
            blockers.push(Owner {
                pid: -1.0,
                process_start: "unknown".into(),
                nonce: name,
                role: "invalid-marker".into(),
                acquired_at: 0.0,
                active_helper: None,
            });
            continue;
        };
        if ctx.ignore_nonces.contains(&owner.nonce)
            && owner.pid == ctx.owner.pid
            && owner.process_start == ctx.owner.process_start
        {
            continue;
        }
        if matches!(probe::probe_owner(&owner, &ctx.probe), ProbeResult::Dead | ProbeResult::Reused) {
            let _ = rm_force(&marker);
        } else {
            blockers.push(owner);
        }
    }
    blockers
}

fn quarantine_invalid_marker(ctx: &Context, name: &str, marker: &Path) -> bool {
    use crate::sys::fs::MetadataExt;
    let Ok(stat) = fs::symlink_metadata(marker) else { return true };
    let mtime_ms = stat.mtime() as f64 * 1000.0 + stat.mtime_nsec() as f64 / 1e6;
    if !stat.is_file() || (now_ms() as f64) - mtime_ms < INVALID_MARKER_GRACE_MS as f64 {
        return false;
    }
    let dir = ctx.paths.root.join("quarantine");
    let moved = fs::create_dir_all(&dir).and_then(|_| fs::rename(marker, dir.join(format!("{name}.unverified-{}", now_ms()))));
    if moved.is_err() {
        return false;
    }
    eprintln!("[store-lease] Moved unreadable reader marker {name} ({} bytes) to {}", stat.len(), dir.display());
    true
}

/// Describes a lease error for a JSON report: the message and any blockers.
pub fn describe(error: &anyhow::Error) -> Value {
    let mut m = Map::new();
    m.insert("error".into(), Value::from(format!("{error:#}")));
    if let Some(t) = error.downcast_ref::<TimeoutError>() {
        let blockers: Vec<Value> =
            t.blockers.iter().map(|b| serde_json::from_str(&b.to_json()).unwrap_or(Value::Null)).collect();
        m.insert("blockers".into(), Value::from(blockers));
    }
    if error.downcast_ref::<AbortError>().is_some() {
        m.insert("aborted".into(), Value::from(true));
    }
    Value::Object(m)
}
