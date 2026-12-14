//! The few `node:path` (posix) functions the walker and watcher lean on, with
//! Node's exact results: `relative`, `basename`, `dirname`, `extname`, `join`,
//! plus `isPathWithin` from `src/lib/utils/path-containment.ts`. On
//! Windows each is `path.win32`'s (`crate::paths::win32`).

use crate::paths::{win32, windows};

/// `path.resolve(p)` for a path the caller already holds.
pub fn resolve(p: &str) -> String {
    crate::paths::resolve("/", p)
}

pub fn join(a: &str, b: &str) -> String {
    if windows() {
        return win32::join(a, b);
    }
    if b.is_empty() {
        return resolve_lexical(a);
    }
    resolve_lexical(&format!("{a}/{b}"))
}

/// `path.join` normalization for an absolute path: `.` and `..` folded,
/// duplicate separators collapsed, no trailing separator.
fn resolve_lexical(p: &str) -> String {
    crate::paths::resolve("/", p)
}

fn split(p: &str) -> Vec<&str> {
    p.split('/').filter(|s| !s.is_empty()).collect()
}

/// `path.relative(from, to)` for two absolute paths.
pub fn relative(from: &str, to: &str) -> String {
    if windows() {
        return win32::relative(from, to, &crate::paths::cwd_string());
    }
    let from = resolve(from);
    let to = resolve(to);
    if from == to {
        return String::new();
    }
    let f = split(&from);
    let t = split(&to);
    let mut common = 0;
    while common < f.len() && common < t.len() && f[common] == t[common] {
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    for _ in common..f.len() {
        parts.push("..");
    }
    parts.extend_from_slice(&t[common..]);
    parts.join("/")
}

/// `.split(path.sep).join("/")`: a relative path as ignore rules read it.
pub fn to_slash(p: String) -> String {
    if windows() { p.replace('\\', "/") } else { p }
}

/// `isPathWithin(root, candidate)`.
pub fn is_path_within(root: &str, candidate: &str) -> bool {
    if windows() {
        let cwd = crate::paths::cwd_string();
        return win32::is_within(&win32::resolve(&[root], &cwd), &win32::resolve(&[candidate], &cwd), &cwd);
    }
    let rel = relative(root, candidate);
    rel.is_empty() || (rel != ".." && !rel.starts_with("../") && !rel.starts_with('/'))
}

pub fn basename(p: &str) -> &str {
    if windows() {
        return win32::basename(p);
    }
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(i) => &t[i + 1..],
        None => t,
    }
}

pub fn dirname(p: &str) -> String {
    if windows() {
        return win32::dirname(p);
    }
    let t = p.trim_end_matches('/');
    match t.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => t[..i].to_string(),
        None if p.starts_with('/') => "/".into(),
        None => ".".into(),
    }
}

/// `path.sep`.
pub fn sep() -> char {
    if windows() { '\\' } else { '/' }
}

/// Whether `c` separates segments: `/`, and `\` too on Windows.
pub fn is_sep(c: char) -> bool {
    c == '/' || (windows() && c == '\\')
}

/// `path.isAbsolute(p)`.
pub fn is_absolute(p: &str) -> bool {
    if windows() { win32::is_absolute(p) } else { p.starts_with('/') }
}

/// `p.endsWith(path.sep) ? p : p + path.sep`.
pub fn with_sep(p: &str) -> String {
    let sep = sep();
    if p.ends_with(sep) { p.to_string() } else { format!("{p}{sep}") }
}

/// `rel === "" || (rel !== ".." && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel))`:
/// a `path.relative` result that stays inside its base.
pub fn rel_inside(rel: &str) -> bool {
    rel.is_empty() || (rel != ".." && !rel.starts_with(&format!("..{}", sep())) && !is_absolute(rel))
}

/// `fs.realpathSync(p)`: std's canonical path, its verbatim `\\?\` prefix
/// dropped on Windows.
pub fn realpath(p: &str) -> std::io::Result<String> {
    let r = std::fs::canonicalize(p)?.to_string_lossy().into_owned();
    Ok(if windows() { win32::strip_verbatim(&r) } else { r })
}

/// `path.extname`, Node's posix algorithm: a leading dot names no extension.
pub fn extname(p: &str) -> &str {
    let b = p.as_bytes();
    let mut start_dot: isize = -1;
    let mut start_part: usize = 0;
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut pre_dot_state = 0;
    let mut i = b.len() as isize - 1;
    while i >= 0 {
        let code = b[i as usize];
        if code == b'/' || (windows() && code == b'\\') {
            if !matched_slash {
                start_part = i as usize + 1;
                break;
            }
            i -= 1;
            continue;
        }
        if end == -1 {
            matched_slash = false;
            end = i + 1;
        }
        if code == b'.' {
            if start_dot == -1 {
                start_dot = i;
            } else if pre_dot_state != 1 {
                pre_dot_state = 1;
            }
        } else if start_dot != -1 {
            pre_dot_state = -1;
        }
        i -= 1;
    }
    if start_dot == -1
        || end == -1
        || pre_dot_state == 0
        || (pre_dot_state == 1 && start_dot == end - 1 && start_dot == start_part as isize + 1)
    {
        return "";
    }
    &p[start_dot as usize..end as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_results() {
        assert_eq!(extname("/a/.gitignore"), "");
        assert_eq!(extname("/a/b.TS"), ".TS");
        assert_eq!(extname("/a/b."), ".");
        assert_eq!(extname("/a/..foo"), ".foo");
        assert_eq!(extname("/a/Makefile"), "");
        assert_eq!(relative("/a/b", "/a/b/c/d"), "c/d");
        assert_eq!(relative("/a/b", "/a/x"), "../x");
        assert_eq!(relative("/a/b", "/a/b"), "");
        assert!(is_path_within("/a/b", "/a/b/c"));
        assert!(!is_path_within("/a/b", "/a/bc"));
        assert_eq!(dirname("/a/b/c"), "/a/b");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(basename("/a/b/c.ts"), "c.ts");
    }

    #[test]
    fn win32_helpers() {
        crate::paths::as_windows(|| {
            assert_eq!(sep(), '\\');
            assert!(is_sep('\\') && is_sep('/'));
            assert!(is_absolute(r"C:\p") && is_absolute(r"\p") && !is_absolute("C:p"));
            assert_eq!(with_sep(r"C:\p"), r"C:\p\");
            assert_eq!(with_sep(r"C:\p\"), r"C:\p\");
            assert!(rel_inside(&relative(r"C:\p", r"C:\p\a")));
            assert!(rel_inside(&relative(r"C:\p", r"C:\p")));
            assert!(!rel_inside(&relative(r"C:\p\a", r"C:\p\b")));
            assert!(!rel_inside(&relative(r"C:\p", r"D:\p\a")));
            assert_eq!(join(r"C:\Users\me", ".gmax/logs"), r"C:\Users\me\.gmax\logs");
            assert_eq!(basename(r"C:\m\x.gguf"), "x.gguf");
            assert_eq!(dirname(r"src\a\b.ts"), r"src\a");
        });
        assert_eq!(sep(), std::path::MAIN_SEPARATOR);
    }
}
