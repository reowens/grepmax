//! The small rules `Searcher.search` ranks with: intent, artifact preference,
//! the archive folder rule, test and doc paths, and the where clause
//! (`src/lib/search/{intent,artifact-preference,archive}.ts`,
//! `buildWhereClause` in `searcher.ts`). JavaScript regexes without the `u`
//! flag treat `\b` and `\w` as ASCII, so these patterns spell that out.

use fancy_regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intent {
    Definition,
    Flow,
    Usage,
    Architecture,
    General,
}

/// `detectIntent`: substring tests on the lowercased query, in order.
pub fn detect_intent(query: &str) -> Intent {
    let q = query.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| q.contains(w));
    if has(&["where is", "what is", "define"]) {
        Intent::Definition
    } else if has(&["how does", "how is", "implementation"]) {
        Intent::Flow
    } else if has(&["example", "how to use", "usage"]) {
        Intent::Usage
    } else if has(&["architecture", "system", "overview"]) {
        Intent::Architecture
    } else {
        Intent::General
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Preference {
    pub tests: bool,
    pub documentation: bool,
    pub history: bool,
}

/// An ASCII word boundary; fancy-regex refuses `(?-u:\b)`.
const B: &str = r"(?:(?<![0-9A-Za-z_])(?=[0-9A-Za-z_])|(?<=[0-9A-Za-z_])(?![0-9A-Za-z_]))";
const W: &str = "[0-9A-Za-z_]";

fn re(pattern: &str) -> Regex {
    Regex::new(&format!("(?i){}", pattern.replace(r"\b", B).replace(r"\w", W))).expect("static regex")
}

static TESTS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(?:tests|specs|fixtures)\b|\b(?:unit|integration|regression|smoke|snapshot|acceptance)\s+(?:tests?|checks?)\b|\b(?:which|what)\s+test\b|\btest\s+(?:files?|cases?|suites?)\b")
});
static DOCS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(?:documentation|docs?|readme|runbooks?)\b|\b(?:guides?|manuals?)(?=\s*(?:[?.!,;:]|$))|\b(?:guides?|manuals?)\s+(?:for|on|about|that|which|describes?|explains?|covers?|advises?|says?|recommends?|should)\b")
});
static DOCS_ACCORDING: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\baccording to (?:the )?(?:[\w-]+\s+){0,4}(?:decision|guide|manual)(?=\s*(?:[,?.!:;]|$))")
});
static HISTORY: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b(?:archived|superseded|deprecated|retired)\b|\b(?:old|older|previous|earlier|original|former|prior)\s+(?:plans?|designs?|versions?|docs?|documents?|approach(?:es)?|decisions?|rulings?|specs?)\b|\bhistory\s+of\b")
});
static TEST_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(^|/)(__tests__|tests?|specs?|benchmark)(/|$)"));
static TEST_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"\.(test|spec)\.[cm]?[jt]sx?$"));
static ARCHIVE_SEGMENT: LazyLock<Regex> = LazyLock::new(|| re(r"^archived?$"));
static SYMBOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*$").unwrap());

fn is_match(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

/// `artifactPreference`.
pub fn artifact_preference(query: &str) -> Preference {
    Preference {
        tests: is_match(&TESTS, query),
        documentation: is_match(&DOCS, query) || is_match(&DOCS_ACCORDING, query),
        history: is_match(&HISTORY, query),
    }
}

/// `String.prototype.trim`: JavaScript also trims U+FEFF and keeps U+0085.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

/// `asSymbolQuery`.
pub fn as_symbol_query(query: &str) -> Option<String> {
    let q = js_trim(query);
    is_match(&SYMBOL, q).then(|| q.to_string())
}

pub fn is_test_path(path: &str) -> bool {
    is_match(&TEST_DIR, path) || is_match(&TEST_FILE, path)
}

/// `isDocOrData`.
pub fn is_doc_or_data(role: Option<&str>, path: &str) -> bool {
    let p = path.to_lowercase();
    role == Some("DOCS")
        || p.ends_with(".md")
        || p.ends_with(".mdx")
        || p.ends_with(".txt")
        || p.ends_with(".json")
        || p.ends_with(".lock")
        || p.contains("/docs/")
}

/// `isMarkdownFile`: the extension after the last dot of the base name.
pub fn is_markdown_file(path: &str) -> bool {
    let base = path.rsplit(crate::walk::node_path::is_sep).next().unwrap_or(path);
    match base.rfind('.') {
        Some(i) if i > 0 => {
            let ext = base[i..].to_lowercase();
            ext == ".md" || ext == ".mdx"
        }
        _ => false,
    }
}

fn with_slash(root: &str) -> String {
    if root.ends_with('/') { root.to_string() } else { format!("{root}/") }
}

/// `containingRoot`: the longest root that contains `path`.
pub fn containing_root(path: &str, roots: &[String]) -> Option<String> {
    let mut best: Option<String> = None;
    for root in roots {
        let base = with_slash(root);
        if path.starts_with(&base) && best.as_ref().is_none_or(|b| base.len() > b.len()) {
            best = Some(base);
        }
    }
    best
}

/// `hasArchiveSegment`: a folder below `root` named archive or archived.
pub fn has_archive_segment(path: &str, root: &str) -> bool {
    let base = with_slash(root);
    let Some(rest) = path.strip_prefix(&base) else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    parts[..parts.len() - 1].iter().any(|s| is_match(&ARCHIVE_SEGMENT, s))
}

pub fn is_archive_scope(prefix: &str, root: &str) -> bool {
    has_archive_segment(&with_slash(prefix), root)
}

pub fn is_doc_status(v: Option<&str>) -> bool {
    matches!(v, Some("archived" | "deprecated" | "outdated"))
}

pub fn escape_sql(s: &str) -> String {
    s.replace('\'', "''")
}

fn starts_with(prefix: &str) -> String {
    format!("starts_with(path, '{}')", escape_sql(prefix))
}

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/")
}

fn str_field<'a>(filters: Option<&'a Value>, key: &str) -> Option<&'a str> {
    filters?.get(key)?.as_str().filter(|s| !s.is_empty())
}

fn str_list(filters: Option<&Value>, key: &str) -> Option<Vec<Value>> {
    filters?.get(key)?.as_array().cloned()
}

/// `buildWhereClause` (the daemon never passes an intent, so the
/// definitions-only branch never applies).
pub fn build_where_clause(path_prefix: Option<&str>, filters: Option<&Value>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(p) = path_prefix.filter(|p| !p.is_empty()) {
        parts.push(starts_with(&normalize_path(p)));
    }
    if let Some(f) = str_field(filters, "file") {
        parts.push(format!("path LIKE '%/{}'", escape_sql(f)));
    }
    if let Some(ex) = str_field(filters, "exclude") {
        let abs = match path_prefix.filter(|p| !p.is_empty()) {
            Some(p) => normalize_path(&format!("{p}{ex}")),
            None => ex.to_string(),
        };
        parts.push(format!("NOT {}", starts_with(&abs)));
    }
    if let Some(list) = str_list(filters, "excludePrefixes") {
        for p in list.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()) {
            parts.push(format!("NOT {}", starts_with(&normalize_path(p))));
        }
    }
    if let Some(list) = str_list(filters, "inPrefixes") {
        let clauses: Vec<String> = list
            .iter()
            .filter_map(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|p| starts_with(&normalize_path(p)))
            .collect();
        if clauses.len() == 1 {
            parts.push(clauses[0].clone());
        } else if clauses.len() > 1 {
            parts.push(format!("({})", clauses.join(" OR ")));
        }
    }
    if let Some(lang) = str_field(filters, "language") {
        let ext = if lang.starts_with('.') { lang.to_string() } else { format!(".{lang}") };
        parts.push(format!("path LIKE '%{}'", escape_sql(&ext)));
    }
    if let Some(role) = str_field(filters, "role") {
        parts.push(format!("role = '{}'", escape_sql(role)));
    }
    if let Some(roots) = str_list(filters, "projectRoots") {
        let roots: Vec<&str> = roots.iter().filter_map(|v| v.as_str()).filter(|s| !s.is_empty()).collect();
        if roots.is_empty() {
            parts.push("1 = 0".to_string());
        } else {
            let c: Vec<String> = roots.iter().map(|r| starts_with(&with_slash(r))).collect();
            parts.push(format!("({})", c.join(" OR ")));
        }
    } else if let Some(legacy) = str_field(filters, "project_roots") {
        let c: Vec<String> = legacy.split(',').map(|r| starts_with(&with_slash(r))).collect();
        parts.push(format!("({})", c.join(" OR ")));
    }
    if let Some(ex) = str_field(filters, "exclude_project_roots") {
        for r in ex.split(',') {
            parts.push(format!("NOT {}", starts_with(&with_slash(r))));
        }
    }
    if let Some(def) = str_field(filters, "def") {
        parts.push(format!("array_contains(defined_symbols, '{}')", escape_sql(def)));
    }
    if let Some(r) = str_field(filters, "ref") {
        parts.push(format!("array_contains(referenced_symbols, '{}')", escape_sql(r)));
    }
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

/// `Number.parseFloat(env) || fallback`.
pub fn env_float_or(name: &str, fallback: f64) -> f64 {
    let v = js_parse_float(&std::env::var(name).unwrap_or_default());
    if v.is_nan() || v == 0.0 { fallback } else { v }
}

/// `Number.parseFloat(env)`, NaN when absent.
pub fn env_float(name: &str) -> f64 {
    js_parse_float(&std::env::var(name).unwrap_or_default())
}

/// `Number.parseInt(env, 10)`, None when absent or not a number.
pub fn env_int(name: &str) -> Option<i64> {
    let s = std::env::var(name).ok()?;
    let s = js_trim(&s);
    let (neg, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let n: i64 = digits[..end].parse().ok()?;
    Some(if neg { -n } else { n })
}

/// The longest leading decimal literal, as `parseFloat` reads it.
pub fn js_parse_float(s: &str) -> f64 {
    let s = js_trim(s);
    let mut best = f64::NAN;
    for end in (1..=s.len()).rev() {
        if !s.is_char_boundary(end) {
            continue;
        }
        let head = &s[..end];
        if head.ends_with(['e', 'E', '+', '-']) {
            continue;
        }
        if let Ok(v) = head.parse::<f64>() {
            if !head.contains(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E') {
                best = v;
                break;
            }
        }
    }
    if best.is_nan() && s.starts_with("Infinity") {
        return f64::INFINITY;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_as_javascript_does() {
        assert_eq!(js_trim("\u{FEFF}\u{3000} a \u{2028}\t"), "a");
        assert_eq!(js_trim("\u{85}a\u{85}"), "\u{85}a\u{85}");
    }

    #[test]
    fn preference_matches_js_cases() {
        assert!(artifact_preference("which test covers this").tests);
        assert!(!artifact_preference("test the connection").tests);
        assert!(artifact_preference("the setup guide").documentation);
        assert!(!artifact_preference("guide rails in code").documentation);
        assert!(artifact_preference("according to the brand decision").documentation);
        assert!(artifact_preference("the older plans").history);
        assert!(!artifact_preference("conversation history").history);
    }

    #[test]
    fn paths_and_symbols() {
        assert!(is_test_path("a/tests/x.ts"));
        assert!(is_test_path("a/x.test.tsx"));
        assert!(!is_test_path("a/testing/x.ts"));
        assert_eq!(as_symbol_query(" createDb "), Some("createDb".into()));
        assert_eq!(as_symbol_query("create db"), None);
        assert!(has_archive_segment("/r/docs/archived/a.md", "/r"));
        assert!(!has_archive_segment("/r/docs/archived.md", "/r"));
        assert!(is_markdown_file("/r/a.MD"));
        assert!(!is_markdown_file("/r/.md"));
    }

    #[test]
    fn parse_float_like_js() {
        assert_eq!(js_parse_float("0.5x"), 0.5);
        assert!(js_parse_float("").is_nan());
        assert_eq!(js_parse_float("2e"), 2.0);
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn markdown_on_windows() {
        crate::paths::as_windows(|| {
            assert!(is_markdown_file(r"C:\p\docs\a.MD"));
            assert!(!is_markdown_file(r"C:\p\notes\.md"));
        });
    }
}
