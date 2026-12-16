//! Read-only ordinary store policy shared by the daemon and private preflight.

use anyhow::{Result, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const REFUSAL: &str = "Protected or unavailable Gmax store. Ordinary access refused.";
pub const ROUTE_ERROR: &str = "Store routing unavailable. Refusing to select a default store.";
pub const MARKER: &str = ".gmax-protected-store";

pub(super) fn metadata(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The walker already knows the canonical directory. Preserve inspection
/// errors there, so cleanup cannot mistake an unreadable policy for absence.
pub fn excluded(dir: &Path, records: &Path, marker: &str) -> std::io::Result<bool> {
    let indexed = match metadata(records)? {
        None => false,
        Some(m) if m.is_dir() => true,
        Some(_) => return Err(std::io::Error::other(REFUSAL)),
    };
    for ancestor in dir.ancestors() {
        if metadata(&ancestor.join(marker))?.is_some() {
            return Ok(true);
        }
        if indexed {
            let key = Sha256::digest(ancestor.to_string_lossy().as_bytes()).iter()
                .map(|byte| format!("{byte:02x}")).collect::<String>();
            if metadata(&records.join(key))?.is_some() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// Resolve the nearest existing ancestor before any mkdir. A dangling link
// cannot establish clearance even when the final component is missing.
pub(super) fn clear(path: &Path, records: &Path) -> std::io::Result<bool> {
    let Some(base) = path.to_str() else { return Ok(false) };
    if base.is_empty() { return Ok(false) }
    let absolute = PathBuf::from(crate::paths::resolve(&crate::paths::cwd_string(), base));
    let mut existing = absolute.as_path();
    while metadata(existing)?.is_none() {
        let Some(parent) = existing.parent() else { return Ok(false) };
        existing = parent;
    }
    let resolved = crate::walk::node_path::realpath(existing.to_str().ok_or(ErrorKind::InvalidData)?)?;
    let mut physical = PathBuf::from(resolved);
    if existing != absolute.as_path() {
        physical.push(absolute.strip_prefix(existing).unwrap());
    }
    let file = existing == absolute.as_path() && !fs::metadata(existing)?.is_dir();
    for root in [&absolute, &physical] {
        let dir = if file { root.parent().ok_or(ErrorKind::InvalidInput)? } else { root.as_path() };
        if excluded(dir, records, MARKER)? {
            return Ok(false);
        }
        if absolute == physical { break }
    }
    Ok(true)
}

pub fn ordinary(path: impl AsRef<Path>) -> Result<()> {
    let home = PathBuf::from(crate::sys::host::home_dir());
    if !home.is_absolute() || !clear(path.as_ref(), &home.join(".gmax/protected-stores")).unwrap_or(false) {
        bail!(REFUSAL);
    }
    Ok(())
}

/// Check the table separately in case its directory is an alias.
pub fn lance(dir: impl AsRef<Path>) -> Result<()> {
    ordinary(dir.as_ref().join("chunks.lance"))
}

pub struct Route {
    pub prefix: String,
    pub home: String,
}

/// Only a genuinely absent table means there are no secondary stores.
/// Do not drop an invalid entry and accidentally match a broader prefix.
pub fn routes(file: &Path) -> Result<Vec<Route>> {
    use serde_json::Value;
    ordinary(file)?;
    let invalid = || anyhow::anyhow!(ROUTE_ERROR);
    let Some(meta) = metadata(file).map_err(|_| invalid())? else { return Ok(vec![]) };
    if !meta.is_file() || meta.len() > 1024 * 1024 { return Err(invalid()) }
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(file).and_then(|f| f.take(1024 * 1024 + 1).read_to_end(&mut bytes)).map_err(|_| invalid())?;
    if bytes.len() as u64 != meta.len() { return Err(invalid()) }
    let parsed: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let mut result = Vec::new();
    let mut prefixes = std::collections::HashSet::new();
    for item in parsed.get("stores").and_then(Value::as_array).ok_or_else(invalid)? {
        let absolute = |key: &str| {
            item.get(key).and_then(Value::as_str)
                .filter(|p| !p.contains('\0') && Path::new(p).is_absolute())
                .map(crate::walk::node_path::resolve).ok_or_else(invalid)
        };
        let prefix = absolute("prefix")?;
        if !prefixes.insert(prefix.clone()) || item.get("mode").is_some_and(|v| v.as_str() != Some("standard")) {
            return Err(invalid());
        }
        result.push(Route { prefix, home: absolute("home")? });
    }
    Ok(result)
}
