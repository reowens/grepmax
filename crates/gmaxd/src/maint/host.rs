//! Host and file checks shared by version cleanup and the full-text refresh:
//! the containment markers (`maintenance-policy.ts`, `fts-refresh.ts` check),
//! disk and memory samples, table inventories (`prune.py` measure, `fts.py`
//! inventory), the lease check and the durable receipt write.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const MIB: u64 = 1024 * 1024;
pub const MAX_FILES: usize = 100_000;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `availableStoreDiskBytes`: ENOENT alone walks up to an ancestor.
pub fn available_disk_bytes(dir: &Path) -> Option<u64> {
    let mut existing = dir.to_path_buf();
    loop {
        let c = std::ffi::CString::new(existing.as_os_str().as_encoded_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0 {
            return Some(stat.f_bavail as u64 * stat.f_frsize as u64);
        }
        let err = std::io::Error::last_os_error();
        let parent = existing.parent()?.to_path_buf();
        if err.raw_os_error() != Some(libc::ENOENT) || parent == existing {
            return None;
        }
        existing = parent;
    }
}

/// `assertStoreMutationAllowed` for an explicit store path: the autostart
/// switch, plus the safety stop and autostart marker in the store's home (the
/// directory holding the store), as `fts-refresh.ts` checks for an explicit
/// table, and in `GMAX_HOME` when it is set.
pub fn assert_mutation_allowed(store: &Path) -> Result<()> {
    if std::env::var("GMAX_NO_AUTOSTART").as_deref() == Ok("1") {
        bail!("gmax store mutation blocked: store mutations are quarantined while daemon autostart is disabled");
    }
    let mut homes: Vec<PathBuf> = store.parent().map(Path::to_path_buf).into_iter().collect();
    if let Ok(home) = std::env::var("GMAX_HOME") {
        homes.push(PathBuf::from(home));
    }
    for home in homes {
        for name in ["safety-stop.json", "autostart-disabled"] {
            if fs::symlink_metadata(home.join(name)).is_ok() {
                bail!("gmax store mutation blocked: {} present in {}", name, home.display());
            }
        }
    }
    Ok(())
}

/// No lease is taken (the store lease is not ported). A store whose lease
/// directory shows an exclusive intent or any reader marker is refused, so a
/// live Node daemon or reader keeps the store.
pub fn assert_no_store_owners(store: &Path) -> Result<()> {
    let root = PathBuf::from(format!("{}.lease", store.display()));
    if root.join("exclusive-intent").exists() {
        bail!("ownership: {} holds an exclusive intent", root.display());
    }
    if let Ok(entries) = fs::read_dir(root.join("readers")) {
        for entry in entries {
            if entry?.file_name().to_string_lossy().ends_with(".json") {
                bail!("ownership: all shared store owners must close first");
            }
        }
    }
    Ok(())
}

/// The exclusive store lease, taken as `refreshFtsStore` takes it: a short
/// timeout so a live daemon or reader refuses promptly.
pub fn take_exclusive_lease(store: &Path, timeout_ms: i64, role: &str) -> Result<crate::lease::StoreLease> {
    let options = crate::lease::Options::new(store).timeout_ms(timeout_ms).role(role);
    tokio::task::block_in_place(|| crate::lease::StoreLease::acquire_exclusive(options))
}

/// `/proc/meminfo` MemAvailable and swap in use, in bytes.
pub fn memory() -> Result<(u64, u64)> {
    let text = fs::read_to_string("/proc/meminfo")?;
    let mut values = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, rest)) = line.split_once(':') {
            let kb: u64 = rest.trim().trim_end_matches(" kB").trim().parse().unwrap_or(u64::MAX);
            values.insert(key.to_string(), kb.saturating_mul(1024));
        }
    }
    let get = |k: &str| values.get(k).copied().filter(|v| *v != u64::MAX);
    match (get("MemAvailable"), get("SwapTotal"), get("SwapFree")) {
        (Some(a), Some(t), Some(f)) if t >= f => Ok((a, t - f)),
        _ => bail!("FTS refresh host memory measurements unavailable"),
    }
}

/// This process's resident set, in bytes.
pub fn rss() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse::<u64>().ok().map(|kb| kb * 1024)
}

/// Every regular file under the table with its size, mtime in ns and inode;
/// refuses symlinks and nonregular entries and stops at `MAX_FILES`.
pub fn inventory(root: &Path) -> Result<BTreeMap<String, (u64, i128, u64)>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            count += 1;
            let kind = entry.file_type()?;
            if count > MAX_FILES || kind.is_symlink() {
                bail!("inventory");
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                let m = entry.metadata()?;
                let rel = entry.path().strip_prefix(root)?.to_string_lossy().into_owned();
                let mtime = m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128;
                files.insert(rel, (m.size(), mtime, m.ino()));
            } else {
                bail!("inventory");
            }
        }
    }
    Ok(files)
}

/// `prune.py` measure: (bytes, allocated bytes, free bytes).
pub fn measure(root: &Path) -> Result<(u64, u64, u64)> {
    let mut total = 0;
    let mut allocated = 0;
    let mut pending = vec![root.to_path_buf()];
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            count += 1;
            if count > MAX_FILES {
                bail!("Recovery metadata scan exceeded bounded file count");
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                bail!("Recovery refuses symlinks inside the table");
            } else if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                let m = entry.metadata()?;
                total += m.size();
                allocated += m.blocks() * 512;
            } else {
                bail!("Recovery refuses nonregular table entries");
            }
        }
    }
    let free = available_disk_bytes(root).context("disk measurement unavailable")?;
    Ok((total, allocated, free))
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Reads a small receipt file: absent is `None`; a symlink, a nonregular file,
/// more than 1 link (when `single_link`) or over 16 KiB is refused.
pub fn read_receipt(file: &Path, single_link: bool) -> Result<Option<Value>> {
    let stat = match fs::symlink_metadata(file) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !stat.is_file() || stat.size() > 16 * 1024 || (single_link && stat.nlink() != 1) {
        bail!("{} is unverified or oversized", file.display());
    }
    Ok(Some(serde_json::from_slice(&fs::read(file)?)?))
}

/// Writes `value` as one JSON line to a fresh temporary in `dir`, syncs it,
/// renames it over `target` and syncs the directory, as the receipts do.
/// `temp_name` takes a fresh UUID and returns the temporary's path.
pub fn write_receipt(dir: &Path, target: &Path, temp_name: impl Fn(&str) -> PathBuf, value: &Value) -> Result<()> {
    let temporary = temp_name(&uuid());
    let result = (|| -> Result<()> {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        file.write_all(format!("{}\n", serde_json::to_string(value)?).as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, target)?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

pub fn realpath(p: &Path) -> Result<PathBuf> {
    fs::canonicalize(p).map_err(|e| anyhow!("{}: {e}", p.display()))
}

pub fn identity_string(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The helpers' process limits (`prune.py` apply_resource_limits, `fts.py`
/// limits, and the environment `lance-cleanup.ts` gives the child), applied
/// to this process before any runtime or Lance pool exists.
pub fn apply_limits(fts: bool) -> Result<()> {
    let io_threads = if fts { "2" } else { "1" };
    for (k, v) in [
        ("RAYON_NUM_THREADS", "1"),
        ("TOKIO_WORKER_THREADS", "1"),
        ("LANCE_CPU_THREADS", "1"),
        ("LANCE_IO_THREADS", io_threads),
        ("OMP_NUM_THREADS", "1"),
        ("OPENBLAS_NUM_THREADS", "1"),
        ("MKL_NUM_THREADS", "1"),
        ("NUMEXPR_NUM_THREADS", "1"),
        ("LANCE_AUTO_MIGRATION", "false"),
    ] {
        // SAFETY: single-threaded here; no runtime or pool has started.
        unsafe { std::env::set_var(k, v) };
    }
    // MALLOC_ARENA_MAX=2 in the child's environment.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    let mut limits = vec![(libc::RLIMIT_CPU, 90, 91), (libc::RLIMIT_NOFILE, 256, 256)];
    if fts {
        limits.push((libc::RLIMIT_FSIZE, 512 * MIB, 512 * MIB));
    }
    #[cfg(target_os = "linux")]
    limits.push((libc::RLIMIT_AS, 2 * 1024 * MIB, 2 * 1024 * MIB));
    for (kind, soft, hard) in limits {
        let limit = libc::rlimit { rlim_cur: soft as libc::rlim_t, rlim_max: hard as libc::rlim_t };
        if unsafe { libc::setrlimit(kind, &limit) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    #[cfg(target_os = "linux")]
    if fts {
        unsafe {
            libc::nice(10);
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            if libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) == 0 {
                let mut keep: libc::cpu_set_t = std::mem::zeroed();
                let mut kept = 0;
                for cpu in 0..libc::CPU_SETSIZE as usize {
                    if kept < 2 && libc::CPU_ISSET(cpu, &set) {
                        libc::CPU_SET(cpu, &mut keep);
                        kept += 1;
                    }
                }
                libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &keep);
            }
        }
    }
    Ok(())
}
