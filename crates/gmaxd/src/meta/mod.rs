//! MetaCache (`src/lib/store/meta-cache.ts`): the per-file entries in
//! `meta.lmdb` that say which content hash, mtime and size the store's rows
//! were written for. Reads and writes the same bytes as Node's `lmdb` 3.5.12
//! with `compression: true` and no shared structures, so Node and `gmaxd`
//! can each open a cache the other wrote. The coherence rules
//! (`cache-coherence.ts`) are in `coherence`.

pub mod cli;
pub mod codec;
pub mod coherence;
pub mod entry;
pub mod env;
pub mod port;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use codec::{Decoded, JsValue, Key};
pub use entry::MetaEntry;

const DOC_STATUS_REFRESH_KEY: &str = "markdown-status-refresh-v1";

/// `DISK_CRITICAL_BYTES` (`src/config.ts`): `GMAX_DISK_CRITICAL_GB`, 5 GB by
/// default.
fn disk_critical_bytes() -> f64 {
    let gb = std::env::var("GMAX_DISK_CRITICAL_GB").ok().and_then(|v| v.trim().parse::<f64>().ok());
    let gb = gb.filter(|g| g.is_finite() && *g > 0.0).unwrap_or(5.0);
    gb * 1024.0 * 1024.0 * 1024.0
}

/// `availableStoreDiskBytes`: ENOENT alone walks up to an ancestor.
fn available_disk_bytes(dir: &Path) -> Option<u64> {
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

/// `assertFreshDiskMutationAllowed`.
pub(crate) fn assert_fresh_disk_mutation_allowed(path: &Path) -> Result<()> {
    match available_disk_bytes(path) {
        Some(b) if (b as f64) >= disk_critical_bytes() => Ok(()),
        _ => bail!("Disk critically low or unknown — writes suspended"),
    }
}

/// `SHARED_ROOT` and `GLOBAL_ROOT` (`src/config.ts`): `~/.gmax` under the
/// process's `HOME`, and `GMAX_HOME` when set, else the shared root.
fn gmax_roots() -> (PathBuf, PathBuf) {
    let home = PathBuf::from(crate::sys::host::home_dir());
    let shared = home.join(".gmax");
    let global = match std::env::var_os("GMAX_HOME").filter(|v| !v.is_empty()) {
        Some(g) => std::path::absolute(PathBuf::from(g)).unwrap_or_default(),
        None => shared.clone(),
    };
    (shared, global)
}

/// `safetyStopReason()` (`safety-latch.ts`) for the shared root: absent is
/// none; a file that is not a valid latch, or cannot be read, still stops.
fn safety_stop_reason(shared: &Path) -> Option<String> {
    let file = shared.join("safety-stop.json");
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some("unreadable safety stop".into()),
    };
    if !meta.is_file() || meta.len() > 8192 {
        return Some("unverified safety stop".into());
    }
    let Ok(text) = std::fs::read_to_string(&file) else { return Some("unreadable safety stop".into()) };
    let latch: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Some("unreadable safety stop".into()),
    };
    let reason = latch["reason"].as_str().map(str::trim).unwrap_or("");
    if latch["schemaVersion"] != 1 || !latch["at"].as_f64().is_some_and(f64::is_finite) || reason.is_empty() {
        return Some("unverified safety stop".into());
    }
    let reason = latch["reason"].as_str().unwrap_or_default().replace(['\r', '\n', '\t'], " ");
    Some(String::from_utf16_lossy(&reason.encode_utf16().take(512).collect::<Vec<_>>()))
}

/// `storeMutationDeniedReason()` (`maintenance-policy.ts`): the shared
/// root's safety stop, then `autostartDisabledReason()` other than
/// `"profile"`: `GMAX_NO_AUTOSTART=1`, or an `autostart-disabled` marker in
/// the global or shared root that is there or cannot be checked.
pub(crate) fn store_mutation_denied_reason() -> Option<String> {
    let (shared, global) = gmax_roots();
    store_mutation_denied_reason_in(&shared, &global)
}

/// [`store_mutation_denied_reason`] for explicit shared and global roots.
pub(crate) fn store_mutation_denied_reason_in(shared: &Path, global: &Path) -> Option<String> {
    let no_autostart = std::env::var("GMAX_NO_AUTOSTART").as_deref() == Ok("1");
    let secondary = std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1");
    denied_reason(shared, global, no_autostart, secondary)
}

/// A secondary store turns autostart off itself (`cli::home::select`) so no
/// daemon holds its drive; that is not a quarantine of its writes, while a
/// marker or a safety stop still is.
fn denied_reason(shared: &Path, global: &Path, no_autostart: bool, secondary: bool) -> Option<String> {
    if let Some(reason) = safety_stop_reason(shared) {
        return Some(format!("host safety stop: {reason}"));
    }
    let quarantined = "store mutations are quarantined while daemon autostart is disabled".to_string();
    if no_autostart && !secondary {
        return Some(quarantined);
    }
    for root in [global, shared] {
        match std::fs::symlink_metadata(root.join("autostart-disabled")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Some(quarantined),
        }
    }
    None
}

/// `assertStoreMutationAllowed()`.
fn assert_store_mutation_allowed() -> Result<()> {
    match store_mutation_denied_reason() {
        Some(reason) => bail!("gmax store mutation blocked: {reason}"),
        None => Ok(()),
    }
}

/// Files under a prefix on a generation mark, and those not yet on it
/// (`countGeneration`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct GenerationCount {
    pub done: usize,
    pub left: usize,
    pub failed: usize,
}

pub struct MetaCache {
    env: env::Env,
    path: PathBuf,
    read_only: bool,
}

fn decode_stored(stored: &[u8]) -> Result<Decoded> {
    match codec::decompress(stored, lmdb_js_sys::DICT)? {
        Some(inflated) => codec::decode_value(&inflated),
        None => codec::decode_value(stored),
    }
}

/// `db.get` as `MetaCache.get` returns it: an object is an entry; `true` (the
/// refresh marker) and any other scalar are no entry.
fn entry_of(stored: &[u8]) -> Result<Option<MetaEntry>> {
    Ok(match decode_stored(stored)? {
        Decoded::Object(fields) => Some(MetaEntry::from_fields(fields)),
        Decoded::Scalar(_) => None,
    })
}

/// The stored bytes for an entry, LZ4-compressed from 1000 bytes as lmdb-js
/// writes them.
fn encode_entry(entry: &MetaEntry) -> Result<Vec<u8>> {
    codec::compress(&codec::encode_record(entry.fields()), lmdb_js_sys::DICT)
}

impl MetaCache {
    /// `new MetaCache(lmdbPath, { readOnly })`. A cache whose containment or
    /// disk check fails opens read-only, and only if it already exists.
    pub fn open(path: &Path, read_only: bool) -> Result<Self> {
        crate::storage::ordinary(path)?;
        let allowed = store_mutation_denied_reason().is_none() && assert_fresh_disk_mutation_allowed(path).is_ok();
        let read_only = read_only || !allowed;
        if read_only {
            if std::fs::symlink_metadata(path).is_err() {
                bail!("gmax metadata cache is quarantined or disk-constrained and unavailable");
            }
        } else {
            assert_store_mutation_allowed()?;
            assert_fresh_disk_mutation_allowed(path)?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
        }
        let env = env::Env::open(path, read_only)?;
        Ok(Self { env, path: path.to_path_buf(), read_only })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    fn assert_writable(&self) -> Result<()> {
        assert_store_mutation_allowed()?;
        assert_fresh_disk_mutation_allowed(&self.path)?;
        if self.read_only {
            bail!("gmax metadata cache was opened read-only; reopen after reviewing containment");
        }
        Ok(())
    }

    pub fn get(&self, file_path: &str) -> Result<Option<MetaEntry>> {
        let key = codec::meta_key(file_path)?;
        self.env.read(|t| match t.get(&key)? {
            Some(stored) => entry_of(stored),
            None => Ok(None),
        })
    }

    /// `put(filePath, entry, rowsUpdated)`.
    pub fn put(&self, file_path: &str, entry: &MetaEntry, rows_updated: bool) -> Result<()> {
        self.write(&[(file_path.to_string(), entry.clone(), rows_updated)], &[])
    }

    /// `delete(filePath)`.
    pub fn delete(&self, file_path: &str) -> Result<()> {
        self.write(&[], &[file_path.to_string()])
    }

    /// The batch processor's MetaCache step (`batch-processor.ts`: each put
    /// with whether its rows were replaced, then the deletes) in one write
    /// transaction, where Node queues the same puts and deletes into lmdb-js's
    /// next batched transaction. Each put keeps a Markdown file's
    /// `docStatusRefresh` as `put` does: `"indexed"` when its rows were
    /// rewritten, otherwise the value already stored, read in the same
    /// transaction. Each put and delete also removes the key an older gmax
    /// wrote for the path (`codec::legacy_meta_key`), as Node's does.
    pub fn write(&self, puts: &[(String, MetaEntry, bool)], deletes: &[String]) -> Result<()> {
        self.assert_writable()?;
        let mut prepared = Vec::with_capacity(puts.len());
        for (p, _, _) in puts {
            prepared.push(codec::meta_key(p)?);
        }
        let delete_keys = deletes.iter().map(|p| codec::meta_key(p)).collect::<Result<Vec<_>>>()?;
        self.env.write(|t| {
            for ((p, entry, rows_updated), key) in puts.iter().zip(&prepared) {
                let refresh = if !crate::index::meta_port::is_markdown_file(p) {
                    None
                } else if *rows_updated {
                    Some("indexed".to_string())
                } else {
                    match t.get(key)? {
                        Some(stored) => entry_of(stored)?.and_then(|e| e.doc_status_refresh().map(str::to_string)),
                        None => None,
                    }
                };
                let value = match refresh {
                    Some(r) => encode_entry(&entry.with(entry::DOC_STATUS_REFRESH, JsValue::Str(r)))?,
                    None => encode_entry(entry)?,
                };
                t.put(key, &value)?;
                if let Some(legacy) = codec::legacy_meta_key(p) {
                    t.del(&legacy)?;
                }
            }
            for (p, key) in deletes.iter().zip(&delete_keys) {
                t.del(key)?;
                if let Some(legacy) = codec::legacy_meta_key(p) {
                    t.del(&legacy)?;
                }
            }
            Ok(())
        })
    }

    /// Deletes, in one transaction, each key `getKeysWithPrefix` lists, as
    /// `remove.ts` and the daemon's project removal do with `delete`: the
    /// listed path's key, and the key an older gmax wrote for it. An older
    /// long key that reads back as another path (a byte 4 dropped) is
    /// missed, as Node misses it. Returns how many listed keys went.
    pub fn delete_prefix(&self, prefix: &str) -> Result<usize> {
        self.assert_writable()?;
        let start = codec::meta_key(prefix)?;
        self.env.write(|t| {
            let keys = Self::prefix_keys(t, &start, prefix)?;
            let mut gone = 0;
            for s in &keys {
                if t.del(&codec::meta_key(s)?)? {
                    gone += 1;
                }
                if let Some(legacy) = codec::legacy_meta_key(s) {
                    t.del(&legacy)?;
                }
            }
            Ok(gone)
        })
    }

    /// `getKeysWithPrefix`: string keys from `prefix` on, in key order,
    /// stopping at the first string that does not start with it. Other keys
    /// are passed over: an older gmax's long key holding a byte 1 to 3
    /// reads as an array.
    pub fn keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>> {
        let start = codec::meta_key(prefix)?;
        self.env.read(|t| Self::prefix_keys(t, &start, prefix))
    }

    fn prefix_keys(t: &env::Txn, start: &[u8], prefix: &str) -> Result<Vec<String>> {
        let mut keys = Vec::new();
        t.range(Some(start), |k, _| match codec::decode_key(k) {
            Key::Str(s) if s.starts_with(prefix) => {
                keys.push(s);
                Ok(true)
            }
            Key::Str(_) => Ok(false),
            _ => Ok(true),
        })?;
        Ok(keys)
    }

    /// `getAllKeys`: every string key, in key order.
    pub fn all_keys(&self) -> Result<Vec<String>> {
        self.env.read(|t| {
            let mut keys = Vec::new();
            t.range(None, |k, _| {
                if let Key::Str(s) = codec::decode_key(k) {
                    keys.push(s);
                }
                Ok(true)
            })?;
            Ok(keys)
        })
    }

    /// `entries()`: each string key holding an object, in key order.
    pub fn for_each_entry(&self, mut f: impl FnMut(&str, MetaEntry) -> Result<()>) -> Result<()> {
        self.env.read(|t| {
            t.range(None, |k, v| {
                if let Key::Str(s) = codec::decode_key(k)
                    && let Some(e) = entry_of(v)?
                {
                    f(&s, e)?;
                }
                Ok(true)
            })
        })
    }

    /// `countGeneration(prefix, mark, failed)`.
    pub fn count_generation(&self, prefix: &str, mark: &str, failed: &HashSet<String>) -> Result<GenerationCount> {
        let start = codec::meta_key(prefix)?;
        self.env.read(|t| {
            let mut count = GenerationCount::default();
            t.range(Some(&start), |k, v| {
                let Key::Str(s) = codec::decode_key(k) else { return Ok(true) };
                if !s.starts_with(prefix) {
                    return Ok(false);
                }
                let Some(e) = entry_of(v)? else { return Ok(true) };
                if e.generation() == Some(mark) {
                    count.done += 1;
                } else if failed.contains(&s) {
                    count.failed += 1;
                } else {
                    count.left += 1;
                }
                Ok(true)
            })?;
            Ok(count)
        })
    }

    /// `hasDocStatusRefresh(root)`: the marker key holds `true`.
    pub fn has_doc_status_refresh(&self, root: &str) -> Result<bool> {
        let key = codec::meta_key_parts(&[DOC_STATUS_REFRESH_KEY, root])?;
        self.env.read(|t| Self::marker_set(t, &key))
    }

    fn marker_set(t: &env::Txn, key: &[u8]) -> Result<bool> {
        Ok(match t.get(key)? {
            Some(stored) => decode_stored(stored)? == Decoded::Scalar(JsValue::Bool(true)),
            None => false,
        })
    }

    /// `commitDocStatusRefresh(root, files)`: in one transaction, unless the
    /// root's marker is already set, each file whose stored hash is still the
    /// observed one and is not `"indexed"` becomes `"pending"`, then the
    /// marker is set.
    pub fn commit_doc_status_refresh(&self, root: &str, files: &[(String, String)]) -> Result<()> {
        self.assert_writable()?;
        let marker = codec::meta_key_parts(&[DOC_STATUS_REFRESH_KEY, root])?;
        self.env.write(|t| {
            if Self::marker_set(t, &marker)? {
                return Ok(());
            }
            for (file, observed_hash) in files {
                let key = codec::meta_key(file)?;
                let current = match t.get(&key)? {
                    Some(stored) => entry_of(stored)?,
                    None => None,
                };
                if let Some(c) = current
                    && c.hash() == Some(observed_hash.as_str())
                    && c.doc_status_refresh() != Some("indexed")
                {
                    let pending = c.with(entry::DOC_STATUS_REFRESH, JsValue::Str("pending".into()));
                    t.put(&key, &encode_entry(&pending)?)?;
                }
            }
            t.put(&marker, &codec::encode_scalar(&JsValue::Bool(true)))
        })
    }

    /// The stored bytes under a path's key, for byte comparisons.
    pub fn raw(&self, file_path: &str) -> Result<Option<Vec<u8>>> {
        let key = codec::meta_key(file_path)?;
        self.env.read(|t| Ok(t.get(&key)?.map(<[u8]>::to_vec)))
    }

    /// Every (key, stored value) in key order, for byte comparisons.
    pub fn for_each_raw(&self, mut f: impl FnMut(&[u8], &[u8]) -> Result<()>) -> Result<()> {
        self.env.read(|t| {
            t.range(None, |k, v| {
                f(k, v)?;
                Ok(true)
            })
        })
    }

    pub fn entry_count(&self) -> Result<usize> {
        Ok(self.env.stat()?.ms_entries)
    }
}

impl std::fmt::Debug for MetaCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaCache").field("path", &self.path).field("read_only", &self.read_only).finish()
    }
}

#[cfg(test)]
mod tests;
