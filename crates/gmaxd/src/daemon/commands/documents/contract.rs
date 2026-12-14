//! `src/lib/mcp/document-contract.ts`, the daemon's half: the limits and
//! states, the checkout's project and store, the requested paths, and the
//! allowlists an answer is built from.
//!
//! A failure is a `String` holding a state name or any other message, as
//! Node throws `new Error(state)`; [`failure`] maps a message that names no
//! state to `search_unavailable`, as `documentFailure` does.

use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::io::ErrorKind;
use std::path::Path;

pub const CONTRACT_VERSION: f64 = 1.0;
pub const LIMIT_QUERY: usize = 500;
pub const LIMIT_PREFIXES: usize = 32;
pub const LIMIT_PATHS: usize = 2000;
pub const LIMIT_PATH_BYTES: usize = 512 * 1024;
pub const LIMIT_FRAME_BYTES: u64 = 1024 * 1024;
pub const CANDIDATES: usize = 50;
pub const DEADLINE_MS: u64 = 10_000;

/// `DOCUMENT_STATES`.
pub const STATES: [&str; 14] = [
    "unsupported_tool",
    "unsupported_daemon",
    "no_index",
    "index_unavailable",
    "daemon_unavailable",
    "store_unavailable",
    "embedding_unavailable",
    "embedding_mismatch",
    "host_pressure",
    "busy",
    "cancelled",
    "timeout",
    "no_coverage",
    "search_unavailable",
];

pub type Fail = String;

pub fn fail(state: &str) -> Fail {
    state.to_string()
}

/// An error that names no state, as a Node error with a `code` or a message.
fn io_fail(e: std::io::Error) -> Fail {
    format!("io: {e}")
}

/// `documentFailure(state)`.
pub fn failure(state: &str) -> Value {
    let state = if STATES.contains(&state) { state } else { "search_unavailable" };
    json!({"ok": false, "state": state})
}

/// `inside(parent, child)`.
pub fn inside(parent: &str, child: &str) -> bool {
    node_path::rel_inside(&node_path::relative(parent, child))
}

/// `fs.realpathSync`, which reads `""` as the working directory.
pub fn realpath(p: &str) -> std::io::Result<String> {
    node_path::realpath(if p.is_empty() { "." } else { p })
}

fn missing(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// `path.extname(p).toLowerCase() === ".md"`.
fn is_md(p: &str) -> bool {
    node_path::extname(p).to_lowercase() == ".md"
}

/// A JavaScript string's `length`: UTF-16 code units.
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `String.prototype.trim()` leaves nothing: JavaScript's white space and
/// line terminators, which take U+FEFF and leave U+0085, unlike Rust's.
pub fn js_blank(s: &str) -> bool {
    s.chars().all(|c| {
        matches!(
            c,
            '\u{9}'..='\u{D}'
                | ' '
                | '\u{A0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
        )
    })
}

/// A number as `JSON.stringify` prints it: integral values have no fraction.
pub fn js_number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 {
        json!(v as i64)
    } else {
        serde_json::Number::from_f64(v).map(Value::Number).unwrap_or(Value::Null)
    }
}

/// `typeof v === "number" && Number.isSafeInteger(v)`.
fn safe_integer(v: &Value) -> Option<f64> {
    let n = v.as_number()?;
    let f = n.as_f64()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0).then_some(f)
}

pub struct Context {
    /// The registered root's real path.
    pub root: String,
    /// The root as the registry names it.
    pub wire_root: String,
    pub checkout: String,
    pub store: String,
    pub last_indexed: Option<String>,
}

/// `readStores(file)`: entries with a string prefix and home; anything
/// unreadable is none.
fn read_stores(file: &Path) -> Vec<String> {
    let Ok(raw) = std::fs::read(file) else { return Vec::new() };
    let Ok(parsed) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&raw)) else { return Vec::new() };
    let Some(stores) = parsed.get("stores").and_then(Value::as_array) else { return Vec::new() };
    stores
        .iter()
        .filter(|s| s.get("prefix").is_some_and(Value::is_string) && s.get("home").is_some_and(Value::is_string))
        .filter_map(|s| s["prefix"].as_str().map(str::to_string))
        .collect()
}

/// `within(child, parent)` of `stores.ts`.
pub(crate) fn within(child: &str, parent: &str) -> bool {
    let rel = node_path::relative(parent, child);
    rel.is_empty() || (!rel.starts_with("..") && !node_path::is_absolute(&rel))
}

/// `candidates(target)` of `stores.ts`: the path, its real path, and the
/// target of the nearest symlink above it with the rest joined on.
pub(crate) fn candidates(target: &str) -> Vec<String> {
    let resolved = node_path::resolve(target);
    let mut out = vec![resolved.clone()];
    let real = realpath(target).unwrap_or_else(|_| resolved.clone());
    if !out.contains(&real) {
        out.push(real);
    }
    let mut cur = resolved;
    let mut tail: Vec<String> = Vec::new();
    while cur != node_path::dirname(&cur) {
        if let Ok(md) = std::fs::symlink_metadata(&cur) {
            if md.file_type().is_symlink() {
                if let Ok(link) = std::fs::read_link(&cur) {
                    let link = crate::paths::resolve(&node_path::dirname(&cur), &link.to_string_lossy());
                    let rest: Vec<&str> = tail.iter().rev().map(String::as_str).collect();
                    let joined = if rest.is_empty() { node_path::join(&link, "") } else { node_path::join(&link, &rest.join("/")) };
                    if !out.contains(&joined) {
                        out.push(joined);
                    }
                    break;
                }
            }
        }
        tail.push(node_path::basename(&cur).to_string());
        cur = node_path::dirname(&cur);
    }
    out
}

/// `matchStore(target).kind === "primary"`: no secondary store's prefix
/// holds any candidate. An offline store is not primary either, so the
/// volume check does not change the answer.
fn is_primary(target: &str, stores_file: &Path) -> bool {
    let prefixes: Vec<String> = read_stores(stores_file).iter().map(|p| node_path::resolve(p)).collect();
    if prefixes.is_empty() {
        return true;
    }
    !candidates(target).iter().any(|cand| prefixes.iter().any(|prefix| within(cand, prefix)))
}

/// `selectDocumentContext(home, cwd)`: the longest registered root that
/// holds the checkout. `stores_file` is `storesFilePath()`, under the user's
/// home, and `secondary` is `GMAX_SECONDARY_STORE === "1"`.
pub fn select_context(home: &str, cwd: &str, stores_file: &Path, secondary: bool) -> Result<Context, Fail> {
    let checkout = realpath(cwd).map_err(io_fail)?;
    match std::fs::metadata(stores_file) {
        Ok(md) if md.len() > LIMIT_FRAME_BYTES => return Err(fail("store_unavailable")),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io_fail(e)),
    }
    if !is_primary(&checkout, stores_file) || secondary {
        return Err(fail("store_unavailable"));
    }
    let registry = node_path::join(home, "projects.json");
    let projects: Value = (|| {
        if std::fs::metadata(&registry).ok()?.len() > LIMIT_FRAME_BYTES {
            return None;
        }
        serde_json::from_str(&String::from_utf8_lossy(&std::fs::read(&registry).ok()?)).ok()
    })()
    .ok_or_else(|| fail("no_index"))?;
    let Value::Array(projects) = projects else { return Err(fail("no_index")) };
    let mut roots: Vec<(String, String, Option<String>)> = Vec::new();
    for project in &projects {
        let Some(wire) = project.get("root").and_then(Value::as_str) else { continue };
        if !project.is_object() || !node_path::is_absolute(wire) || project.get("status").and_then(Value::as_str) == Some("error") {
            continue;
        }
        let Ok(root) = realpath(wire) else { continue };
        if inside(&root, &checkout) {
            roots.push((root, wire.to_string(), indexed_at(project.get("lastIndexed"))));
        }
    }
    roots.sort_by_key(|(root, _, _)| std::cmp::Reverse(js_len(root)));
    let Some((root, wire_root, last_indexed)) = roots.into_iter().next() else { return Err(fail("no_index")) };
    Ok(Context { root, wire_root, checkout, store: node_path::join(home, "lancedb"), last_indexed })
}

/// `documentPaths(value, context, "prefixes")`.
pub fn prefixes(value: Option<&Value>, ctx: &Context) -> Result<Vec<String>, Fail> {
    Ok(resolve_paths(value, ctx, LIMIT_PREFIXES, false)?.0)
}

/// `documentCoveragePaths(value, context)`: the paths and how many distinct
/// ones were asked for.
pub fn coverage_paths(value: Option<&Value>, ctx: &Context) -> Result<(Vec<String>, usize), Fail> {
    resolve_paths(value, ctx, LIMIT_PATHS, true)
}

/// `resolveDocumentPaths`. `allow_missing` is the coverage mode, which also
/// asks each path to be a Markdown file; prefixes are any folder or file.
fn resolve_paths(value: Option<&Value>, ctx: &Context, limit: usize, allow_missing: bool) -> Result<(Vec<String>, usize), Fail> {
    let no = || fail("no_coverage");
    let Some(Value::Array(list)) = value else { return Err(no()) };
    let is_paths = allow_missing;
    if list.len() > limit
        || (!is_paths && list.is_empty())
        || serde_json::to_string(list).map_or(usize::MAX, |s| s.len()) > LIMIT_PATH_BYTES
    {
        return Err(no());
    }
    let mut paths: Vec<String> = Vec::new();
    let mut asked: Vec<&str> = Vec::new();
    for input in list {
        let input = match input.as_str() {
            Some(s) if !s.is_empty() && !s.contains('\0') && node_path::is_absolute(s) => s,
            _ => return Err(no()),
        };
        if !asked.contains(&input) {
            asked.push(input);
        }
        let real = match realpath(input) {
            Ok(r) => r,
            Err(e) if allow_missing && missing(&e) && is_md(input) => {
                // Validate the nearest surviving parent too: missing paths
                // outside the selected scope are invalid, not silently
                // accepted coverage.
                let mut parent = node_path::dirname(&node_path::resolve(input));
                loop {
                    match realpath(&parent) {
                        Ok(rp) if inside(&ctx.checkout, &rp) && inside(&ctx.root, &rp) => break,
                        Ok(_) => return Err(no()),
                        Err(e) if missing(&e) && parent != node_path::dirname(&parent) => {
                            parent = node_path::dirname(&parent);
                        }
                        Err(_) => return Err(no()),
                    }
                }
                continue;
            }
            Err(_) => return Err(no()),
        };
        if !inside(&ctx.checkout, &real) || !inside(&ctx.root, &real) {
            return Err(no());
        }
        if is_paths && (!is_md(&real) || !std::fs::metadata(&real).map_err(io_fail)?.is_file()) {
            return Err(no());
        }
        let wire = node_path::join(&ctx.wire_root, &node_path::relative(&ctx.root, &real));
        if !paths.contains(&wire) {
            paths.push(wire);
        }
    }
    if serde_json::to_string(&paths).map_or(usize::MAX, |s| s.len()) > LIMIT_PATH_BYTES {
        return Err(no());
    }
    Ok((paths, asked.len()))
}

/// `documentGeneration(value)`: a safe positive integer.
pub fn generation(value: Option<&Value>) -> Option<f64> {
    value.and_then(safe_integer).filter(|g| *g > 0.0)
}

/// `documentIndexedAt(value)`: an ISO date or date-time `Date.parse` takes.
pub fn indexed_at(value: Option<&Value>) -> Option<String> {
    let s = value?.as_str()?;
    (js_len(s) <= 40 && iso_parses(s)).then(|| s.to_string())
}

fn digits(s: &str, n: usize) -> Option<u32> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// The pattern `^\d{4}-\d{2}-\d{2}(?:T[\d:.]+(?:Z|[+-]\d{2}:\d{2}))?$` and a
/// finite `Date.parse`: V8 takes month 1 to 12 and day 1 to 31 whatever the
/// month, a time of `HH:mm`, `HH:mm:ss` or `HH:mm:ss.f…` with hour 24 only at
/// exactly midnight, and an offset hour below 24.
fn iso_parses(s: &str) -> bool {
    if !s.is_ascii() || s.len() < 10 {
        return false;
    }
    let (date, rest) = s.split_at(10);
    let d: Vec<&str> = date.split('-').collect();
    let ymd = match d.as_slice() {
        [y, m, d] => digits(y, 4).zip(digits(m, 2)).zip(digits(d, 2)),
        _ => None,
    };
    let Some(((_, month), day)) = ymd else { return false };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let Some(rest) = rest.strip_prefix('T') else { return false };
    let (time, zone) = if let Some(t) = rest.strip_suffix('Z') {
        (t, None)
    } else if rest.len() > 6 && matches!(rest.as_bytes()[rest.len() - 6], b'+' | b'-') {
        let (t, z) = rest.split_at(rest.len() - 6);
        (t, Some(&z[1..]))
    } else {
        return false;
    };
    if time.is_empty() || !time.bytes().all(|b| b.is_ascii_digit() || b == b':' || b == b'.') {
        return false;
    }
    if let Some(z) = zone {
        let ok = match z.split_once(':') {
            Some((h, m)) => digits(h, 2).is_some_and(|h| h < 24) && digits(m, 2).is_some_and(|m| m < 60),
            None => false,
        };
        if !ok {
            return false;
        }
    }
    let (clock, fraction) = match time.split_once('.') {
        Some((c, f)) => (c, Some(f)),
        None => (time, None),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m] if fraction.is_none() => (digits(h, 2), digits(m, 2), Some(0)),
        [h, m, sec] => (digits(h, 2), digits(m, 2), digits(sec, 2)),
        _ => return false,
    };
    let (Some(h), Some(m), Some(sec)) = (h, m, sec) else { return false };
    let ms = match fraction {
        Some(f) if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) => return false,
        Some(f) => f.bytes().take(3).fold((0u32, 0), |(v, n), b| (v * 10 + u32::from(b - b'0'), n + 1)).0,
        None => 0,
    };
    m < 60 && sec < 60 && (h < 24 || (h == 24 && m == 0 && sec == 0 && ms == 0))
}

/// `documentMtime(value)`: a finite number from 0 to 8.64e15.
pub fn mtime(value: f64) -> Option<f64> {
    (value.is_finite() && (0.0..=8_640_000_000_000_000.0).contains(&value)).then_some(value)
}

/// `documentIndexState(value)`: the allowlisted index fields in Node's key
/// order; a missing `indexing` or any listed field of the wrong type marks
/// the answer degraded.
pub fn index_state(value: &Value) -> Value {
    let empty = Map::new();
    let source = value.as_object().unwrap_or(&empty);
    let mut out = Map::new();
    let has = |k: &str| source.contains_key(k);
    let mut invalid = !source.get("indexing").is_some_and(Value::is_boolean);
    for key in ["indexing", "verifying", "degraded", "catchupRunning"] {
        match source.get(key) {
            Some(v @ Value::Bool(_)) => {
                out.insert(key.into(), v.clone());
            }
            _ if has(key) => invalid = true,
            _ => {}
        }
    }
    for key in ["pendingFiles", "failedFiles", "overflowCount"] {
        match source.get(key) {
            Some(v) if safe_integer(v).is_some_and(|n| n >= 0.0) => {
                out.insert(key.into(), v.clone());
            }
            _ if has(key) => invalid = true,
            _ => {}
        }
    }
    for key in ["lastReconciledAt", "catchupMs"] {
        match source.get(key) {
            Some(v) if v.as_number().and_then(|n| n.as_f64()).and_then(mtime).is_some() => {
                out.insert(key.into(), v.clone());
            }
            _ if has(key) => invalid = true,
            _ => {}
        }
    }
    match source.get("watcherMode") {
        Some(Value::String(m)) if ["native", "polling", "recovering", "degraded"].contains(&m.as_str()) => {
            out.insert("watcherMode".into(), json!(m));
        }
        _ if has("watcherMode") => invalid = true,
        _ => {}
    }
    match source.get("watcherReason") {
        Some(v @ Value::String(_)) => {
            out.insert("watcherReason".into(), v.clone());
        }
        _ if has("watcherReason") => invalid = true,
        _ => {}
    }
    if invalid {
        out.insert("degraded".into(), json!(true));
    }
    Value::Object(out)
}

/// `documentQueryState(value)`.
pub fn query_state(value: &str) -> &str {
    if ["ready", "busy", "embedding_unavailable", "host_pressure"].contains(&value) { value } else { "embedding_unavailable" }
}

/// `canonicalPointer(input, context)`: the real path of a Markdown file
/// inside the checkout and the root, else none.
pub fn canonical_pointer(input: &str, ctx: &Context) -> Option<String> {
    let real = realpath(input).ok()?;
    (inside(&ctx.checkout, &real)
        && inside(&ctx.root, &real)
        && is_md(&real)
        && std::fs::metadata(&real).is_ok_and(|m| m.is_file()))
    .then_some(real)
}

fn sql_string(input: &str) -> String {
    format!("'{}'", input.replace('\'', "''"))
}

/// `documentFilter(prefixes)` (`document-search-handler.ts`): rows at or
/// under any prefix whose path ends in `.md`, any case.
pub fn document_filter(prefixes: &[String]) -> String {
    let each: Vec<String> = prefixes
        .iter()
        .map(|prefix| {
            let dir = node_path::with_sep(prefix);
            format!(
                "(path = {} OR (path >= {} AND path < {}))",
                sql_string(prefix),
                sql_string(&dir),
                sql_string(&format!("{dir}\u{ffff}"))
            )
        })
        .collect();
    format!("({}) AND lower(path) LIKE '%.md'", each.join(" OR "))
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn windows_containment() {
        crate::paths::as_windows(|| {
            assert!(inside(r"C:\p", r"C:\p\docs\a.md"));
            assert!(!inside(r"C:\p\a", r"C:\p\b"));
            assert!(within(r"C:\p\a", r"C:\p"));
            assert!(!within(r"D:\x", r"C:\p"));
            assert!(document_filter(&[r"C:\p".to_string()]).contains(r"path >= 'C:\p\'"));
        });
    }
}
