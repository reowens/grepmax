//! Ordinary source exclusions are independent of ignore files and store
//! selection. Never read a marker's contents or cache a negative decision.
use super::node_path::realpath;
use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::Path;

pub const MARKER: &str = ".gmax-private";
pub const REFUSAL: &str = "Ordinary indexing refused by private root policy.";
pub const READ_REFUSAL: &str = "Ordinary read refused by private root policy.";

fn excluded(dir: &Path, host: &Path) -> io::Result<bool> {
    Ok(crate::storage::excluded(dir, host, MARKER)?
        || crate::storage::excluded(dir, &host.with_file_name("protected-stores"), crate::storage::MARKER)?)
}

/// Let walks distinguish exclusions from I/O errors so an unreadable policy
/// cannot be mistaken for a successful scan during stale-row cleanup.
pub fn protected(dir: &str, canonical: &str) -> io::Result<bool> {
    let home = crate::sys::host::home_dir();
    if !Path::new(&home).is_absolute() {
        return Err(io::Error::other(REFUSAL));
    }
    let host = Path::new(&home).join(".gmax/private-roots");
    Ok(excluded(Path::new(dir), &host)? || (dir != canonical && excluded(Path::new(canonical), &host)?))
}

// The last directories of a queued path may have disappeared. Keep the
// resolved prefix, including any symlink into a host-only exclusion.
fn check_dir(dir: &str) -> io::Result<bool> {
    let absolute = crate::paths::resolve("", dir);
    let mut existing = Path::new(&absolute);
    loop {
        match std::fs::symlink_metadata(existing) {
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => existing = existing.parent().ok_or(e)?,
            Err(e) => return Err(e),
        }
    }
    let target = realpath(existing.to_str().ok_or(ErrorKind::InvalidData)?)?;
    let rest = Path::new(&absolute).strip_prefix(existing).map_err(io::Error::other)?;
    if rest.as_os_str().is_empty() { return protected(&absolute, &target) }
    let physical = Path::new(&target).join(rest);
    protected(&absolute, physical.to_str().ok_or(ErrorKind::InvalidData)?)
}

pub fn blocked(dir: &str) -> bool {
    check_dir(dir).unwrap_or(true)
}

/// Keep stale rows for ordinary missing files, while checking the current
/// lexical and physical location of each indexed path. Memoize only within
/// one read operation, so an enrollment applies even to an already-open store.
#[derive(Default)]
pub struct ReadVisibility {
    dirs: HashMap<String, bool>,
    files: HashMap<String, bool>,
}

impl ReadVisibility {
    fn file(&mut self, path: &str) -> bool {
        let dir = super::node_path::dirname(path);
        if !*self.dirs.entry(dir).or_insert_with_key(|dir| !blocked(dir)) {
            return false;
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) => meta.is_file(),
            Err(e) => e.kind() == ErrorKind::NotFound,
        }
    }

    pub fn allows(&mut self, path: &str) -> bool {
        let path = Path::new(path);
        if !path.is_absolute() || path.file_name().is_some_and(|name| name == MARKER || name == crate::storage::MARKER) {
            return false;
        }
        let Some(path) = path.to_str() else { return false };
        if let Some(&allowed) = self.files.get(path) {
            return allowed;
        }
        let allowed = self.file(path);
        self.files.insert(path.to_owned(), allowed);
        allowed
    }
}

/// A direct source read can follow an existing in-scope file alias. Both
/// the requested path and its target must be clear before opening it.
pub fn source_readable(path: &str, canonical: &str) -> bool {
    [path, canonical].into_iter().all(|file| {
        let name = super::node_path::basename(file);
        name != MARKER && name != crate::storage::MARKER
    }) && !protected(&super::node_path::dirname(path), &super::node_path::dirname(canonical)).unwrap_or(true)
}

pub fn target_blocked(path: &str) -> bool {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => blocked(path),
        Ok(m) if m.is_file() => !realpath(path).is_ok_and(|canonical| source_readable(path, &canonical)),
        Err(e) if e.kind() == ErrorKind::NotFound => blocked(path),
        _ => true,
    }
}

pub fn read_source(path: &str) -> io::Result<Vec<u8>> {
    use crate::sys::fs::{MetadataExt, OpenOptionsExt};
    use std::io::Read;

    let refused = || io::Error::new(ErrorKind::PermissionDenied, READ_REFUSAL);
    // A PDF's bytes are never shown as source: its page text lives in the
    // index, so displays fall back to the stored rows.
    if super::patterns::is_pdf(path) {
        return Err(io::Error::new(ErrorKind::InvalidData, "a PDF is read from its indexed page text"));
    }
    let absolute = crate::paths::resolve("", path);
    let canonical = realpath(&absolute)?;
    if !source_readable(&absolute, &canonical) || !std::fs::metadata(&canonical)?.is_file() {
        return Err(refused());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(crate::sys::fs::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    opts.custom_flags(crate::sys::fs::O_NOFOLLOW);
    let mut file = opts.open(&canonical)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(refused());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let current = std::fs::symlink_metadata(&canonical)?;
    if !current.is_file() || opened.dev() != current.dev() || opened.ino() != current.ino()
        || realpath(&absolute)? != canonical || !source_readable(&absolute, &canonical) {
        return Err(refused());
    }
    Ok(bytes)
}

/// Check each source once per dispatch. Missing files can be ordinary
/// queued events, but a replacement symlink must never supply a row.
pub fn check_sources<'a>(paths: impl IntoIterator<Item = &'a str>) -> anyhow::Result<()> {
    let mut files = HashSet::new();
    let mut dirs = HashSet::new();
    for path in paths {
        if !files.insert(path) { continue }
        let dir = super::node_path::dirname(path);
        if dirs.insert(dir.clone()) && blocked(&dir) { anyhow::bail!(REFUSAL) }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => anyhow::bail!(REFUSAL),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::policy::{DirStatus, FileStatus, ProjectFilePolicy};

    #[test]
    fn ordinary_source_reads_follow_current_markers_and_aliases() {
        let base = std::env::temp_dir().join(format!("gmax-private-read-{}", uuid::Uuid::new_v4()));
        let private = base.join("private");
        std::fs::create_dir_all(&private).unwrap();
        let source = private.join("source.ts");
        std::fs::write(&source, b"source").unwrap();
        let source = source.to_str().unwrap();
        assert_eq!(read_source(source).unwrap(), b"source");
        let marker = private.join(MARKER);
        std::fs::write(&marker, "").unwrap();
        assert!(target_blocked(source));
        assert!(read_source(source).is_err());
        assert!(read_source(marker.to_str().unwrap()).is_err());
        // A PDF's bytes are never read for display.
        let pdf = std::path::Path::new(source).with_file_name("report.PDF");
        std::fs::write(&pdf, b"%PDF-1.4\n%%EOF\n").unwrap();
        assert_eq!(read_source(pdf.to_str().unwrap()).unwrap_err().kind(), ErrorKind::InvalidData);
        #[cfg(unix)]
        {
            let dir_alias = base.join("alias");
            std::os::unix::fs::symlink(&private, &dir_alias).unwrap();
            assert!(read_source(dir_alias.join("source.ts").to_str().unwrap()).is_err());
            let file_alias = base.join("source.ts");
            std::os::unix::fs::symlink(source, &file_alias).unwrap();
            assert!(read_source(file_alias.to_str().unwrap()).is_err());
            assert!(!ReadVisibility::default().allows(dir_alias.join("missing.ts").to_str().unwrap()));
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn exclusions_apply_to_warm_scopes_aliases_and_host_only_records() {
        let base = std::env::temp_dir().join(format!("gmax-private-{}", uuid::Uuid::new_v4()));
        let dir = base.join("nested");
        let file = dir.join("main.ts");
        let host = base.join("records");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, "export const n = 1;").unwrap();
        let policy = ProjectFilePolicy::new(base.to_str().unwrap());
        assert!(matches!(policy.classify_file(file.to_str().unwrap()), FileStatus::Indexable(_)));
        let marker = dir.join(MARKER);
        std::fs::write(&marker, "").unwrap();
        assert!(policy.is_policy_file(marker.to_str().unwrap()));
        assert!(matches!(policy.classify_directory(dir.to_str().unwrap()), DirStatus::Excluded(_)));
        assert!(matches!(policy.classify_file(file.to_str().unwrap()), FileStatus::Excluded(_)));
        let public = base.join("ordinary.ts");
        std::fs::write(&public, "export const ordinary = 2;").unwrap();
        let mut seen = Vec::new();
        let mut state = crate::walk::walker::WalkState::default();
        crate::walk::walker::walk(base.to_str().unwrap(), &policy, &mut state, &mut |path| {
            seen.push(path);
            true
        });
        assert!(state.root_complete && state.errors.is_empty());
        assert_eq!(seen, ["ordinary.ts"]);
        assert!(crate::walk::content::read_file_snapshot(file.to_str().unwrap(), base.to_str()).is_err());
        assert!(crate::walk::content::read_file_snapshot(public.to_str().unwrap(), base.to_str()).is_ok());
        #[cfg(unix)]
        {
            let alias = base.join("alias");
            let inner = dir.join("inner");
            std::fs::create_dir(&inner).unwrap();
            std::os::unix::fs::symlink(&inner, &alias).unwrap();
            assert!(blocked(alias.to_str().unwrap()));
            assert!(blocked(alias.join("gone/src").to_str().unwrap()));
            let dangling = base.join("dangling");
            std::os::unix::fs::symlink(base.join("absent"), &dangling).unwrap();
            assert!(blocked(dangling.join("src").to_str().unwrap()));
            let link = base.join("file.ts");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(check_sources([link.to_str().unwrap()]).is_err());
        }
        std::fs::remove_file(marker).unwrap();
        std::fs::create_dir(&host).unwrap();
        let key = crate::chunk::sha256_hex(dir.to_str().unwrap().as_bytes());
        std::fs::write(host.join(key), "").unwrap();
        assert!(excluded(&dir.join("child"), &host).unwrap());
        assert!(!excluded(&base, &host).unwrap());
        std::fs::remove_dir_all(base).unwrap();
    }
}
