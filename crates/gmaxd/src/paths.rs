//! `src/lib/utils/path-containment.ts`: `path.resolve` and the project-root
//! containment check. `resolve_contained_path` is lexical unless the caller
//! asks for `verify_existing_target`, which canonicalizes the root and the
//! deepest existing ancestor of the candidate (symlinks resolved) and checks
//! containment again, as Node's `resolveContainedPath` does.

use std::path::{Component, Path, PathBuf};

#[path = "paths/win32.rs"]
pub mod win32;

/// Whether paths follow `path.win32`: the host's answer, which a test can
/// switch on for its own thread with `as_windows`.
#[cfg(not(test))]
#[inline]
pub fn windows() -> bool {
    cfg!(windows)
}

#[cfg(test)]
thread_local! {
    static WINDOWS: std::cell::Cell<bool> = const { std::cell::Cell::new(cfg!(windows)) };
}

#[cfg(test)]
pub fn windows() -> bool {
    WINDOWS.with(std::cell::Cell::get)
}

/// Runs `f` with this thread's paths read as `path.win32` reads them.
#[cfg(test)]
pub fn as_windows<T>(f: impl FnOnce() -> T) -> T {
    let before = WINDOWS.with(|w| w.replace(true));
    let out = f();
    WINDOWS.with(|w| w.set(before));
    out
}

/// `process.cwd()` as a string, for the `win32` functions.
pub fn cwd_string() -> String {
    std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContainmentError {
    pub root: String,
    pub candidate: String,
}

impl std::fmt::Display for PathContainmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Path is outside project root: {}", self.candidate)
    }
}

impl std::error::Error for PathContainmentError {}

#[derive(Default, Clone, Copy)]
pub struct ContainOptions {
    /// `allowRoot: false` refuses the root itself.
    pub allow_root: Option<bool>,
    pub verify_existing_target: bool,
}

/// Lexical normalization of an absolute path: `.` dropped, `..` pops, no
/// trailing separator except for `/` itself.
fn normalize(p: &Path) -> String {
    let mut out = PathBuf::from("/");
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
            _ => {}
        }
    }
    out.to_string_lossy().into_owned()
}

/// `path.resolve(...segments)` with the process working directory as the base.
pub fn resolve(base: &str, input: &str) -> String {
    if windows() {
        return win32::resolve(&[base, input], &cwd_string());
    }
    let joined = if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else if Path::new(base).is_absolute() {
        Path::new(base).join(input)
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(base).join(input)
    };
    normalize(&joined)
}

/// `isWithinResolved`: `path.relative(root, candidate)` is empty or does not
/// climb out of the root.
fn is_within(root: &str, candidate: &str) -> bool {
    if windows() {
        return win32::is_within(root, candidate, &cwd_string());
    }
    if root == candidate {
        return true;
    }
    let prefix = if root == "/" { "/".to_string() } else { format!("{root}/") };
    candidate.starts_with(&prefix)
}

/// `canonicalizeExistingPath`: realpath of the deepest existing ancestor,
/// with the rest of the path joined back on.
fn canonicalize_existing(candidate: &str) -> String {
    let mut existing = PathBuf::from(candidate);
    while !existing.exists() {
        match existing.parent() {
            Some(parent) if parent != existing => existing = parent.to_path_buf(),
            _ => return candidate.to_string(),
        }
    }
    let Ok(canonical) = std::fs::canonicalize(&existing) else { return candidate.to_string() };
    let rest = Path::new(candidate).strip_prefix(&existing).map(Path::to_path_buf).unwrap_or_default();
    if windows() {
        let canonical = win32::strip_verbatim(&canonical.to_string_lossy());
        return win32::resolve(&[&canonical, &rest.to_string_lossy()], &cwd_string());
    }
    normalize(&canonical.join(rest))
}

/// `fs.realpathSync`'s spelling: std's verbatim prefix dropped on Windows.
fn win32_realpath(p: &str) -> String {
    if windows() { win32::strip_verbatim(p) } else { p.to_string() }
}

pub fn resolve_contained_path(root: &str, input: &str, opts: ContainOptions) -> Result<String, PathContainmentError> {
    if input.contains('\0') {
        return Err(PathContainmentError { root: resolve(root, ""), candidate: input.to_string() });
    }
    let resolved_root = resolve(root, "");
    let candidate = resolve(&resolved_root, input);
    if !is_within(&resolved_root, &candidate) || (opts.allow_root == Some(false) && candidate == resolved_root) {
        return Err(PathContainmentError { root: resolved_root, candidate });
    }
    if opts.verify_existing_target {
        let canonical_root = std::fs::canonicalize(&resolved_root)
            .map(|p| win32_realpath(&p.to_string_lossy()))
            .map_err(|_| PathContainmentError { root: resolved_root.clone(), candidate: candidate.clone() })?;
        if !is_within(&canonical_root, &canonicalize_existing(&candidate)) {
            return Err(PathContainmentError { root: resolved_root, candidate });
        }
    }
    Ok(candidate)
}

/// The daemon's callers pass no options, as Node's handlers do.
pub fn contained(root: &str, input: &str) -> Result<String, PathContainmentError> {
    resolve_contained_path(root, input, ContainOptions::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gmaxd-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn lexical_containment() {
        assert_eq!(contained("/r/p", "src/a.ts").unwrap(), "/r/p/src/a.ts");
        assert_eq!(contained("/r/p", "/r/p/src/").unwrap(), "/r/p/src");
        assert_eq!(contained("/r/p", ".").unwrap(), "/r/p");
        let e = contained("/r/p", "../outside.ts").unwrap_err();
        assert_eq!(e.to_string(), "Path is outside project root: /r/outside.ts");
        assert!(contained("/r/p", "/r/pp/x").is_err());
        assert!(contained("/r/p", "a\0b").unwrap_err().to_string().ends_with("a\0b"));
        let no_root = ContainOptions { allow_root: Some(false), ..Default::default() };
        assert!(resolve_contained_path("/r/p", "", no_root).is_err());
    }

    #[test]
    fn verify_existing_target_follows_symlinks() {
        let base = scratch("symlink");
        let root = base.join("project");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();
        symlink(&outside, root.join("escape")).unwrap();
        let root_s = root.to_string_lossy().to_string();
        let verify = ContainOptions { verify_existing_target: true, ..Default::default() };
        // Lexically inside, so the default check passes, as Node's does.
        assert!(contained(&root_s, "escape/secret.txt").is_ok());
        // Resolved through the link it is outside; a missing file under the
        // link resolves through its existing parent.
        assert!(resolve_contained_path(&root_s, "escape/secret.txt", verify).is_err());
        assert!(resolve_contained_path(&root_s, "escape/missing/deeper.txt", verify).is_err());
        assert_eq!(
            resolve_contained_path(&root_s, "src/new.ts", verify).unwrap(),
            format!("{root_s}/src/new.ts")
        );
        // A root reached through a symlink still contains its own files.
        let link_root = base.join("link-root");
        symlink(&root, &link_root).unwrap();
        let link_s = link_root.to_string_lossy().to_string();
        assert_eq!(resolve_contained_path(&link_s, "src", verify).unwrap(), format!("{link_s}/src"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
