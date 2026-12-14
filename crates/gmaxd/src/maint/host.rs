//! Host and file checks shared by version cleanup and the full-text refresh:
//! the containment markers (`maintenance-policy.ts`, `fts-refresh.ts` check),
//! disk and memory samples, table inventories (`prune.py` measure, `fts.py`
//! inventory), taking the store lease and the durable receipt write.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use crate::sys::fs::{MetadataExt, OpenOptionsExt};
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
        #[cfg(unix)]
        let err = {
            let c = std::ffi::CString::new(existing.as_os_str().as_encoded_bytes()).ok()?;
            let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0 {
                return Some(stat.f_bavail as u64 * stat.f_frsize as u64);
            }
            std::io::Error::last_os_error()
        };
        #[cfg(windows)]
        let err = match crate::sys::host::disk_available(&existing) {
            Ok(free) => return Some(free),
            Err(e) => e,
        };
        let parent = existing.parent()?.to_path_buf();
        if err.kind() != std::io::ErrorKind::NotFound || parent == existing {
            return None;
        }
        existing = parent;
    }
}

/// The containment check `fts-refresh.ts` runs for an explicit table:
/// `assertStoreMutationAllowed()` (the shared safety stop in `$HOME/.gmax`,
/// `GMAX_NO_AUTOSTART=1` and the autostart markers, as the MetaCache gate
/// reads them), then the safety stop and autostart marker in the store's home,
/// the directory holding the store. Version cleanup runs the same check, so
/// it also refuses on the store's home markers, which Node's
/// `version-cleanup.ts` does not read.
pub fn assert_mutation_allowed(store: &Path) -> Result<()> {
    if let Some(reason) = crate::meta::store_mutation_denied_reason() {
        bail!("gmax store mutation blocked: {reason}");
    }
    assert_store_home_allowed(store)
}

fn assert_store_home_allowed(store: &Path) -> Result<()> {
    if let Some(home) = store.parent() {
        for name in ["safety-stop.json", "autostart-disabled"] {
            if fs::symlink_metadata(home.join(name)).is_ok() {
                bail!("gmax store mutation blocked: {} present in {}", name, home.display());
            }
        }
    }
    Ok(())
}

/// The exclusive store lease, taken as `refreshFtsStore` and the daemon's
/// version cleanup take it: a short timeout so a live daemon or reader
/// refuses promptly. `None` keeps the default role.
pub fn take_exclusive_lease(store: &Path, timeout_ms: i64, role: Option<&str>) -> Result<crate::lease::StoreLease> {
    take_exclusive_lease_until(store, timeout_ms, role, None)
}

/// [`take_exclusive_lease`] whose wait ends with the lease's `Aborted` once
/// `abort` is set (the caller's signal).
pub fn take_exclusive_lease_until(
    store: &Path,
    timeout_ms: i64,
    role: Option<&str>,
    abort: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<crate::lease::StoreLease> {
    let mut options = crate::lease::Options::new(store).timeout_ms(timeout_ms);
    options.role = role.map(str::to_string);
    options.abort = abort;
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
    // MALLOC_ARENA_MAX=2 in the child's environment; musl's malloc has no
    // arenas and no `mallopt`.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    #[cfg(unix)]
    {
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
    // The helpers set these with Python's `resource` module, which Windows
    // does not have, so they fail there before any work.
    if cfg!(windows) {
        bail!("the maintenance helpers' process limits (setrlimit) do not exist on Windows");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = base.join(format!("gmaxd-host-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn latch(dir: &Path) {
        let text = r#"{"schemaVersion":1,"at":1733712345678,"reason":"test stop"}"#;
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("safety-stop.json"), text).unwrap();
    }

    #[test]
    fn the_shared_safety_stop_blocks_as_the_metacache_gate_does() {
        let dir = scratch("shared");
        let (shared, global) = (dir.join("home/.gmax"), dir.join("gmax-home"));
        fs::create_dir_all(&global).unwrap();
        assert_eq!(crate::meta::store_mutation_denied_reason_in(&shared, &global), None);
        latch(&shared);
        let reason = crate::meta::store_mutation_denied_reason_in(&shared, &global).unwrap();
        assert_eq!(reason, "host safety stop: test stop");
        // A safety stop in GMAX_HOME alone does not, as in Node.
        fs::remove_file(shared.join("safety-stop.json")).unwrap();
        latch(&global);
        assert_eq!(crate::meta::store_mutation_denied_reason_in(&shared, &global), None);
        fs::write(global.join("autostart-disabled"), "").unwrap();
        assert!(crate::meta::store_mutation_denied_reason_in(&shared, &global).is_some());
    }

    #[test]
    fn the_store_home_markers_block() {
        let dir = scratch("store-home");
        let store = dir.join("lancedb");
        assert!(assert_store_home_allowed(&store).is_ok());
        fs::write(dir.join("autostart-disabled"), "").unwrap();
        assert!(assert_store_home_allowed(&store).is_err());
        fs::remove_file(dir.join("autostart-disabled")).unwrap();
        latch(&dir);
        assert!(assert_store_home_allowed(&store).is_err());
    }
}
