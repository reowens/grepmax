//! `src/lib/index/watcher-ignore.ts`: the ignore set a native subscription
//! attaches with, read from the same policy the indexer walks, and how
//! `@parcel/watcher` 2.6.0 applies it (`wrapper.js` and its native
//! `Watcher::isIgnored`): a plain string is an absolute path prefix, a glob
//! is matched in full against the path relative to the root, and a RegExp
//! is searched in that relative path.

use super::super::gitignore::Ignore;
use super::super::node_path::{basename, join, relative, to_slash};
use super::super::patterns::root_ignore_patterns;
use super::super::policy::{DEFAULT_IGNORE_POLICY, DirStatus, PROJECT_IGNORE_POLICY, ProjectFilePolicy};
use super::super::walker::walk_directories;
use std::sync::LazyLock;

/// One entry of the ignore list handed to Parcel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeIgnore {
    /// A string with no `*`: Parcel resolves it against the root as a path.
    Literal(String),
    /// A string with `*`: a picomatch glob.
    Glob(String),
    /// `new RegExp(source)`.
    Regex(String),
}

impl NativeIgnore {
    pub fn from_string(s: String) -> Self {
        if s.contains('*') { NativeIgnore::Glob(s) } else { NativeIgnore::Literal(s) }
    }

    /// `String(pattern)`: a RegExp prints as `/source/`, with `/` escaped
    /// in the source as JavaScript's `source` getter escapes it.
    pub fn display(&self) -> String {
        match self {
            NativeIgnore::Literal(s) | NativeIgnore::Glob(s) => s.clone(),
            NativeIgnore::Regex(src) => format!("/{}/", escape_regexp_source(src)),
        }
    }

    pub fn is_plain_string(&self) -> bool {
        matches!(self, NativeIgnore::Literal(_))
    }
}

fn escape_regexp_source(src: &str) -> String {
    let mut out = String::new();
    let mut in_class = false;
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push(c);
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            '[' => {
                in_class = true;
                out.push(c);
            }
            ']' => {
                in_class = false;
                out.push(c);
            }
            '/' if !in_class => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

static PROJECT_LINE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[A-Za-z0-9_.*/-]+$").unwrap());
static PLAIN_PATH: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[A-Za-z0-9_. /-]+$").unwrap());

/// `nativeProjectIgnoreGlobs(content, scope)`: the positive, plain subset of
/// a policy file as Parcel globs; any negation drops the whole file.
pub fn native_project_ignore_globs(content: &str, scope: &str) -> Vec<String> {
    let lines: Vec<String> = content
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).trim_end_matches(' ').to_string())
        .collect();
    if lines.iter().any(|l| l.starts_with('!')) {
        return Vec::new();
    }
    let mut result: Vec<String> = Vec::new();
    let mut add = |g: String, result: &mut Vec<String>| {
        if !result.contains(&g) {
            result.push(g);
        }
    };
    for line in &lines {
        if line.is_empty() || line.starts_with('#') || !PROJECT_LINE.is_match(line) {
            continue;
        }
        let pattern = line.strip_prefix('/').unwrap_or(line);
        let pattern = pattern.strip_suffix('/').unwrap_or(pattern);
        if pattern.is_empty() || pattern.split('/').any(|p| p == "." || p == "..") {
            continue;
        }
        let mut filter = Ignore::new();
        filter.add(line);
        if filter.ignores(".gmaxignore") || filter.ignores(".gitignore") {
            continue;
        }
        if pattern.split('/').any(|p| p.contains("**") && p != "**") {
            continue;
        }
        let anchored = line.starts_with('/') || pattern.contains('/');
        let tail = if anchored { pattern.to_string() } else { format!("**/{pattern}") };
        let glob = if scope.is_empty() { tail } else { format!("{scope}/{tail}") };
        if !line.ends_with('/') {
            add(glob.clone(), &mut result);
        }
        add(format!("{glob}/**"), &mut result);
    }
    result
}

/// `WATCHER_IGNORE_GLOBS`.
pub static WATCHER_IGNORE_GLOBS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut v = native_project_ignore_globs(&root_ignore_patterns().join("\n"), "");
    v.push("**/.!*!*".to_string());
    v
});

const NATIVE_EXCLUSION_LIMIT: usize = 8;

fn literal_priority(name: &str, depth: i64) -> i64 {
    let base = match name {
        ".git" | "node_modules" => {
            if depth == 0 {
                1000
            } else {
                500
            }
        }
        ".dev" => {
            if depth == 0 {
                950
            } else {
                550
            }
        }
        ".build" | "DerivedData" => 800,
        ".next" => 700,
        _ => {
            if depth == 0 {
                600
            } else {
                200
            }
        }
    };
    base - depth * 10
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Darwin,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") { Platform::Darwin } else { Platform::Linux }
    }
}

/// `readNativeWatcherIgnores(root, platform)`.
pub fn read_native_watcher_ignores(root: &str, platform: Platform) -> Vec<NativeIgnore> {
    let policy = ProjectFilePolicy::new(root);
    let mut globs: Vec<String> = Vec::new();
    let mut literals: Vec<(String, i64)> = Vec::new();
    let mut project_excluded: Vec<String> = Vec::new();
    walk_directories(root, &policy, &mut |d| {
        let rel = to_slash(relative(root, &d.path));
        if !rel.is_empty() && !PLAIN_PATH.is_match(&rel) {
            return true;
        }
        match &d.result {
            DirStatus::Traverse => {
                let rules = policy.ignore_rules(&d.path).unwrap_or_default();
                globs.extend(native_project_ignore_globs(&rules, &rel));
            }
            DirStatus::Excluded(reason) if *reason == DEFAULT_IGNORE_POLICY || *reason == PROJECT_IGNORE_POLICY => {
                if *reason == PROJECT_IGNORE_POLICY {
                    project_excluded.push(rel.clone());
                }
                literals.push((rel.clone(), literal_priority(basename(&d.path), d.depth as i64 - 1)));
            }
            _ => {}
        }
        true
    });
    let filters = native_watcher_filters(&globs);
    let mut out: Vec<NativeIgnore> = Vec::new();
    if platform != Platform::Darwin {
        for (rel, _) in &literals {
            if project_excluded.contains(rel) {
                out.push(NativeIgnore::from_string(rel.clone()));
            }
        }
    } else {
        // localeCompare on these plain paths; byte order stands in for ICU.
        literals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (rel, _) in literals.iter().take(NATIVE_EXCLUSION_LIMIT) {
            out.push(NativeIgnore::from_string(rel.clone()));
        }
    }
    out.extend(filters);
    out
}

fn regex_escape_js(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `nativeWatcherFilters`: globs stay globs; a pattern with no `*` becomes a
/// RegExp so it never lands in Parcel's (macOS-limited) path list.
fn native_watcher_filters(project_globs: &[String]) -> Vec<NativeIgnore> {
    WATCHER_IGNORE_GLOBS
        .iter()
        .chain(project_globs.iter())
        .map(|p| {
            if p.contains('*') {
                NativeIgnore::Glob(p.clone())
            } else {
                NativeIgnore::Regex(format!("^{}(?:/|$)", regex_escape_js(p)))
            }
        })
        .collect()
}

/// `verifyNativeWatcherIgnores`: recheck the chosen literals, reread the rest.
pub fn verify_native_watcher_ignores(root: &str, ignores: &[NativeIgnore], platform: Platform) -> Vec<NativeIgnore> {
    let policy = ProjectFilePolicy::new(root);
    let mut out: Vec<NativeIgnore> = Vec::new();
    for p in ignores {
        let NativeIgnore::Literal(rel) = p else { continue };
        if let DirStatus::Excluded(reason) = policy.classify_directory(&join(root, rel))
            && (reason == DEFAULT_IGNORE_POLICY || reason == PROJECT_IGNORE_POLICY)
        {
            out.push(p.clone());
        }
    }
    out.extend(read_native_watcher_ignores(root, platform).into_iter().filter(|p| !p.is_plain_string()));
    out
}

/// `watcherIgnoreIdentity`.
pub fn watcher_ignore_identity(ignores: &[NativeIgnore]) -> String {
    serde_json::to_string(&ignores.iter().map(|p| p.display()).collect::<Vec<_>>()).unwrap_or_default()
}

/// A glob as Parcel compiles it: picomatch's source, matched in full.
pub fn glob_regex(glob: &str) -> Option<fancy_regex::Regex> {
    fancy_regex::Regex::new(&super::picomatch::make_re_source(glob)?).ok()
}

/// The compiled ignore set, applied the way Parcel's native watcher does.
pub struct NativeMatcher {
    root: String,
    paths: Vec<String>,
    globs: Vec<fancy_regex::Regex>,
    regexes: Vec<fancy_regex::Regex>,
}

impl NativeMatcher {
    pub fn new(root: &str, ignores: &[NativeIgnore]) -> Self {
        let mut m = NativeMatcher { root: root.to_string(), paths: vec![], globs: vec![], regexes: vec![] };
        for p in ignores {
            match p {
                NativeIgnore::Literal(s) => m.paths.push(join(root, s)),
                NativeIgnore::Glob(g) => {
                    if let Some(r) = glob_regex(g) {
                        m.globs.push(r);
                    }
                }
                NativeIgnore::Regex(src) => {
                    if let Ok(r) = fancy_regex::Regex::new(src) {
                        m.regexes.push(r);
                    }
                }
            }
        }
        m
    }

    /// The ignored paths, resolved against the root: Parcel's
    /// `mIgnorePaths`, which FSEvents excludes.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    pub fn is_ignored(&self, abs: &str) -> bool {
        for p in &self.paths {
            if abs == p || (abs.len() > p.len() && abs.starts_with(p.as_str()) && abs.as_bytes()[p.len()] == b'/') {
                return true;
            }
        }
        let base = format!("{}/", self.root);
        let Some(rel) = abs.strip_prefix(&base) else { return false };
        self.globs.iter().any(|g| g.is_match(rel).unwrap_or(false)) || self.regexes.iter().any(|r| r.is_match(rel).unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_globs_follow_node() {
        let globs = native_project_ignore_globs("dist\n/build/\n# c\nlogs/*.log\nweird[x]\na/**/b\na**b\n.gitignore\n*\n", "pkg");
        assert_eq!(
            globs,
            vec!["pkg/**/dist", "pkg/**/dist/**", "pkg/build/**", "pkg/logs/*.log", "pkg/logs/*.log/**", "pkg/a/**/b", "pkg/a/**/b/**"]
        );
        assert!(native_project_ignore_globs("dist\n!keep\n", "").is_empty(), "a negation drops the file");
        assert!(WATCHER_IGNORE_GLOBS.contains(&"**/node_modules/**".to_string()));
        assert_eq!(WATCHER_IGNORE_GLOBS.last().map(String::as_str), Some("**/.!*!*"));
    }

    #[test]
    fn identity_prints_regexps_as_javascript_does() {
        let ignores = vec![
            NativeIgnore::Literal("vendor".into()),
            NativeIgnore::Glob("**/x/**".into()),
            NativeIgnore::Regex(format!("^{}(?:/|$)", regex_escape_js("a.b/c"))),
        ];
        assert_eq!(watcher_ignore_identity(&ignores), r#"["vendor","**/x/**","/^a\\.b\\/c(?:\\/|$)/"]"#);
    }

    #[test]
    fn matcher_applies_paths_globs_and_regexps() {
        let m = NativeMatcher::new(
            "/r",
            &[
                NativeIgnore::Literal("vendor".into()),
                NativeIgnore::Glob("**/node_modules/**".into()),
                NativeIgnore::Regex("^gen(?:/|$)".into()),
            ],
        );
        for p in ["/r/vendor", "/r/vendor/a", "/r/a/node_modules", "/r/node_modules/x", "/r/gen", "/r/gen/x"] {
            assert!(m.is_ignored(p), "{p}");
        }
        for p in ["/r/vendorx", "/r/a/node_modulesx", "/r/xgen", "/r/genx", "/other/vendor"] {
            assert!(!m.is_ignored(p), "{p}");
        }
    }

    /// `GMAXD_GLOB_CASES=<file>` from `globs-node.ts`: every glob's matches
    /// equal picomatch's, and each root's ignore set equals Node's.
    #[test]
    #[ignore]
    fn globs_equal_picomatch() {
        let file = std::env::var("GMAXD_GLOB_CASES").expect("GMAXD_GLOB_CASES");
        let cases: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let paths: Vec<&str> = cases["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        let mut bad = 0;
        let mut source_bad = 0;
        let mut checked = 0usize;
        for g in cases["globs"].as_array().unwrap() {
            let g = g.as_str().unwrap();
            let source = super::super::picomatch::make_re_source(g).unwrap();
            if source != cases["sources"][g].as_str().unwrap() {
                source_bad += 1;
                eprintln!("source differs for {g}:\n rust {source}\n node {}", cases["sources"][g]);
            }
            let re = fancy_regex::Regex::new(&source).unwrap();
            let want: std::collections::HashSet<u64> =
                cases["matches"][g].as_array().unwrap().iter().map(|i| i.as_u64().unwrap()).collect();
            let mut here = 0;
            for (i, p) in paths.iter().enumerate() {
                checked += 1;
                let hit = re.is_match(p).unwrap();
                if hit != want.contains(&(i as u64)) {
                    here += 1;
                    if here <= 3 {
                        eprintln!("glob {g} path {p}: rust {hit} picomatch {}", !hit);
                    }
                }
            }
            if here > 0 {
                eprintln!("glob {g}: {here} mismatches; picomatch {}", cases["sources"][g]);
            }
            bad += here;
        }
        let mut identity_bad = 0;
        for (root, want) in cases["identities"].as_object().unwrap() {
            let got = watcher_ignore_identity(&read_native_watcher_ignores(root, Platform::Linux));
            if got != want.as_str().unwrap() {
                identity_bad += 1;
                eprintln!("identity differs for {root}:\n rust {got}\n node {want}");
            }
        }
        eprintln!("checked={checked} source_mismatches={source_bad} glob_mismatches={bad} identity_mismatches={identity_bad}");
        assert_eq!((source_bad, bad, identity_bad), (0, 0, 0));
    }
}
