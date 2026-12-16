//! `src/commands/context.ts`: a token-budgeted summary of a topic (search,
//! bodies, skeletons, related files) or of a path named outright. With no
//! daemon the topic is searched in this process (`embed_local::search_project`),
//! whose failures end the command as Node's do.

use super::common::*;
use super::skeleton::{SkelResult, models_home, read_contained_text, skeletonize_file};
use crate::chunk::js;
use crate::cli::home::cwd;
use crate::cli::ipc;
use crate::cli::out::{js_number, locale_compare, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::cli::store_access::{Failure, StoreRead, with_store_read};
use crate::paths::{ContainOptions, resolve, resolve_contained_path};
use crate::walk::node_path;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};
use std::path::Path;

/// `estimateTokens(text)`: `Math.ceil(text.length / 4)` in UTF-16 units.
pub(crate) fn estimate_tokens(text: &str) -> f64 {
    text.encode_utf16().count().div_ceil(4) as f64
}

/// `BudgetedSections` and `addSection`: a section goes in only when it fits.
struct Budgeted {
    sections: Vec<String>,
    tokens_used: f64,
}

impl Budgeted {
    fn add(&mut self, text: String, budget: f64) -> bool {
        let tokens = estimate_tokens(&text);
        if self.tokens_used + tokens > budget {
            return false;
        }
        self.sections.push(text);
        self.tokens_used += tokens;
        true
    }
}

/// `relPath(projectRoot, p)`.
pub(crate) fn rel(root: &str, p: &str) -> String {
    match p.strip_prefix(root).and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) => rest.to_string(),
        None => p.to_string(),
    }
}

fn verify() -> ContainOptions {
    ContainOptions { verify_existing_target: true, ..Default::default() }
}

/// `Number.parseInt(raw || dflt, 10) || dflt`.
fn int_or(raw: Option<&str>, dflt: &str) -> f64 {
    let fallback = parse_int(dflt);
    let n = parse_int(raw.filter(|s| !s.is_empty()).unwrap_or(dflt));
    if n.is_nan() || n == 0.0 { fallback } else { n }
}

/// JavaScript truthiness for a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    crate::cli::footer::truthy(v)
}

/// `chunkPath(chunk)`: `String(chunk.path || chunk.metadata?.path || "")`.
fn chunk_path(r: &Value) -> String {
    let v = [r.get("path"), r.get("metadata").and_then(|m| m.get("path"))].into_iter().find(|v| truthy(*v)).flatten();
    v.map(|v| s(Some(v))).unwrap_or_default()
}

/// The first of `keys` that is neither null nor missing (`??`).
fn first_present<'a>(r: &'a Value, keys: &[&str], nested: &str) -> Option<&'a Value> {
    keys.iter()
        .map(|k| r.get(*k))
        .chain(std::iter::once(r.get("generated_metadata").and_then(|g| g.get(nested))))
        .find(|v| v.is_some_and(|v| !v.is_null()))
        .flatten()
}

/// `chunkStartLine(chunk)`.
fn chunk_start_line(r: &Value) -> f64 {
    first_present(r, &["start_line", "startLine"], "start_line").map(|v| num(Some(v))).unwrap_or(0.0)
}

/// `chunkEndLine(chunk)`.
fn chunk_end_line(r: &Value) -> f64 {
    match first_present(r, &["end_line", "endLine"], "end_line") {
        Some(v) => num(Some(v)),
        None => chunk_start_line(r),
    }
}

/// `toArr(chunk.defined_symbols)`.
fn defined_symbols(r: &Value) -> &[Value] {
    r.get("defined_symbols").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// `toArr(chunk.defined_symbols)?.[0]`, `None` for a missing or null first.
fn first_symbol(r: &Value) -> Option<String> {
    defined_symbols(r).first().filter(|v| !v.is_null()).map(|v| s(Some(v)))
}

/// `String(chunk.parent_symbol || "")`.
fn parent_symbol(r: &Value) -> String {
    let v = r.get("parent_symbol");
    if truthy(v) { s(v) } else { String::new() }
}

/// `isPathWithin(projectRoot, p)`, both resolved from the working directory.
fn is_path_within(root: &str, p: &str) -> bool {
    let base = cwd();
    node_path::is_path_within(&resolve(&base, root), &resolve(&base, p))
}

/// `arr.slice(start, end)` for a list `len` long, with JavaScript's integer
/// conversion and negative offsets.
pub(crate) fn slice_bounds(len: usize, start: f64, end: f64) -> (usize, usize) {
    let at = |v: f64| -> usize {
        let v = if v.is_nan() { 0.0 } else { v.trunc() };
        if v < 0.0 { (len as f64 + v).max(0.0) as usize } else { v.min(len as f64) as usize }
    };
    let (a, b) = (at(start), at(end));
    (a, b.max(a))
}

/// JavaScript's `\w`: ASCII letters, digits and underscore.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// JavaScript's `\s` as a regex class.
const JS_SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// `findEnclosingSignature(lines, startLine, parentSymbol)`: the definition
/// line of `parent` nearest above `start`, trimmed, with its 0-based index.
fn find_enclosing_signature(lines: &[&str], start: f64, parent: &str) -> Option<(String, usize)> {
    if parent.is_empty() || !parent.chars().all(is_word) || start.is_nan() {
        return None;
    }
    let b = r"(?-u:\b)";
    let pattern = format!(
        r"(?:{b}(?:class|function|interface|enum|struct|trait|impl|def|fn|type|const|let|var){b}[^=]*{b}{parent}{b}|{b}{parent}{b}{JS_SPACE}*[(:=])"
    );
    let re = regex::Regex::new(&pattern).ok()?;
    let from = start.min(lines.len() as f64);
    if from < 1.0 {
        return None;
    }
    (0..from as usize).rev().find(|&i| re.is_match(lines[i])).map(|i| (trim(lines[i]).to_string(), i))
}

/// `resolveContainedExistingPath(projectRoot, topic, {cwd: root, onOutside: "throw"})`.
fn path_target(project_root: &str, root: &str, topic: &str) -> Result<Option<String>, Failure> {
    let first = if node_path::is_absolute(topic) { resolve(topic, "") } else { resolve(root, topic) };
    let mut outside = None;
    for candidate in [first, resolve(project_root, topic)] {
        if !Path::new(&candidate).exists() {
            continue;
        }
        match resolve_contained_path(project_root, &candidate, verify()) {
            Ok(p) => return Ok(Some(p)),
            Err(e) => {
                outside.get_or_insert(e);
            }
        }
    }
    match outside {
        Some(e) => Err(Failure::Error(e.to_string())),
        None => Ok(None),
    }
}

/// `new Skeletonizer().init()`: it makes the grammars directory.
fn init_skeletonizer() {
    let _ = std::fs::create_dir_all(models_home().join("grammars"));
}

/// `skeletonizer.isSupported(file).supported`.
fn skeleton_supported(file: &str) -> bool {
    crate::chunk::chunker::grammar_for(&js::extname(file).to_lowercase()).is_some()
}

/// The skeleton blob both modes print.
fn skeleton_blob(root: &str, file: &str, r: &SkelResult) -> String {
    format!("\n--- {} (skeleton, ~{} tokens) ---\n{}", rel(root, file), r.tokens, r.skeleton)
}

/// `renderPathContext(target, absPath, projectRoot, budget)`.
fn render_path_context(target: &str, abs: &str, root: &str, budget: f64) -> Result<Budgeted, Failure> {
    let mut state = Budgeted { sections: vec![], tokens_used: 0.0 };
    state.add(format!("=== Context: \"{target}\" ==="), budget);

    let meta = std::fs::metadata(abs).map_err(|e| Failure::Error(node_fs_error(&e, "stat", abs, None)))?;
    let kind = if meta.is_dir() { "directory" } else { "file" };
    state.add(format!("\n## Target\n{} [{kind}]", rel(root, abs)), budget);

    if meta.is_dir() {
        if crate::walk::private::blocked(abs) {
            return Err(Failure::Error(crate::walk::private::READ_REFUSAL.into()));
        }
        let read = std::fs::read_dir(abs).map_err(|e| Failure::Error(node_fs_error(&e, "scandir", abs, None)))?;
        let mut entries: Vec<(String, bool)> = read
            .filter_map(Result::ok)
            .filter(|e| match e.file_type() {
                Ok(t) if t.is_dir() || t.is_symlink() => e.path().to_str().is_some_and(|p| !crate::walk::private::target_blocked(p)),
                Ok(_) => true,
                Err(_) => false,
            })
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.file_type().is_ok_and(|t| t.is_dir())))
            .filter(|(name, _)| !name.starts_with('.'))
            .collect();
        entries.sort_by(|a, b| locale_compare(&a.0, &b.0));
        let lines: Vec<String> = entries.iter().take(40).map(|(name, dir)| format!("{} {name}", if *dir { "dir " } else { "file" })).collect();
        if !lines.is_empty() {
            state.add(format!("\n## Directory Entries\n{}", lines.join("\n")), budget);
        }
        return Ok(state);
    }

    let content = read_contained_text(root, abs)?;
    init_skeletonizer();
    if skeleton_supported(abs) {
        let r = skeletonize_file(abs, &content);
        if r.success {
            state.add(format!("\n## File Structure{}", skeleton_blob(root, abs, &r)), budget);
        }
    }

    let lines: Vec<&str> = content.split('\n').collect();
    let shown = lines.len().min(120);
    let omitted = if lines.len() > shown { format!("\n... (+{} more lines)", lines.len() - shown) } else { String::new() };
    state.add(format!("\n## File Excerpt\n--- {}:1 ---\n{}{omitted}", rel(root, abs), lines[..shown].join("\n")), budget);
    Ok(state)
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match context(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Context generation failed:", &f),
    }
}

/// A whole `--max-results` for the daemon's `limit`: `null` for one too
/// long to be finite, as `JSON.stringify` writes `Infinity`; from 9e18 up
/// the same number in exponent form.
fn limit_json(n: f64) -> Value {
    if !n.is_finite() {
        Value::Null
    } else if n.abs() < 9.0e18 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// The search round trip, else `Searcher.search` in this process.
fn search(project_root: &str, topic: &str, max_results: f64) -> Result<Vec<Value>, Failure> {
    let limit = limit_json(max_results);
    let cmd = json!({
        "cmd": "search",
        "projectRoot": project_root,
        "query": topic,
        "limit": limit,
        "pathPrefix": project_root,
        "rerank": true,
    });
    with_store_read(
        "context",
        StoreRead {
            daemon: &mut || ipc::send(&cmd, Some(60_000)),
            in_process: &mut || crate::cli::embed_local::search_project(project_root, topic, max_results, true),
            render: &mut |resp| Ok(resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default()),
            fallback_on_oversize: false,
            extra_fallback: None,
            daemon_error_message: None,
            skip_daemon: false,
        },
    )
}

fn context(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let topic = arg(inv, 0).unwrap_or_default();
    let budget = int_or(opt_str(inv, "budget"), "4000");
    let max_results = int_or(opt_str(inv, "maxResults"), "10");

    let project_root = find_project_root(root);
    ensure_project_paths(&project_root);

    if let Some(abs) = path_target(&project_root, root, &topic)? {
        let mut rendered = render_path_context(&topic, &abs, &project_root, budget)?;
        rendered.sections.push(format!("\n(~{}/{} tokens used)", js_number(rendered.tokens_used), js_number(budget)));
        log(&rendered.sections.join("\n"));
        return Ok(0);
    }

    let data = search(&project_root, &topic, max_results)?;
    let scoped: Vec<&Value> = data.iter().filter(|r| is_path_within(&project_root, &chunk_path(r))).collect();
    if scoped.is_empty() {
        log(&format!("No results found for \"{topic}\"."));
        return Ok(0);
    }

    let header = format!("=== Context: \"{topic}\" ===");
    let mut tokens_used = estimate_tokens(&header);
    let mut sections = vec![header];

    // Entry points: the orchestrators, else the top 3.
    let orchestrators: Vec<&Value> = scoped.iter().copied().filter(|r| r.get("role").and_then(Value::as_str) == Some("ORCHESTRATION")).collect();
    let entry_points = if orchestrators.is_empty() { scoped.iter().take(3).copied().collect() } else { orchestrators };
    let mut ep = vec!["\n## Entry Points".to_string()];
    for r in entry_points.iter().take(5) {
        let parent = parent_symbol(r);
        let sym = first_symbol(r).unwrap_or_else(|| if parent.is_empty() { String::new() } else { format!("(in {parent})") });
        let role = if truthy(r.get("role")) { s(r.get("role")) } else { "IMPLEMENTATION".into() };
        ep.push(format!("{}:{} {sym} [{role}]", rel(&project_root, &chunk_path(r)), js_number(chunk_start_line(r) + 1.0)));
    }
    let ep_text = ep.join("\n");
    if tokens_used + estimate_tokens(&ep_text) <= budget {
        tokens_used += estimate_tokens(&ep_text);
        sections.push(ep_text);
    }

    // Key function bodies, packed so an oversized one leaves room for the rest.
    let top: Vec<&Value> = entry_points.iter().take(3).copied().collect();
    let blobs: Vec<Option<String>> = top.iter().map(|r| body_blob(&project_root, r)).collect();
    // `packByBudget` with `atLeastOne: false`: the scores fall in distinct
    // buckets, so it is a greedy pass in relevance order.
    let room = budget - tokens_used;
    let mut used = 0.0;
    let mut picked: Vec<&str> = vec![];
    for blob in blobs.iter().flatten() {
        let tokens = estimate_tokens(blob);
        if used + tokens > room {
            continue;
        }
        used += tokens;
        picked.push(blob);
    }
    if !picked.is_empty() {
        sections.push(format!("\n## Key Functions{}", picked.concat()));
        tokens_used += used;
    }

    // Skeletons of the first 5 files.
    let unique: Vec<String> = scoped
        .iter()
        .filter_map(|r| resolve_contained_path(&project_root, &chunk_path(r), verify()).ok())
        .filter(|p| !p.is_empty())
        .collect::<IndexSet<String>>()
        .into_iter()
        .take(5)
        .collect();
    init_skeletonizer();
    let mut skel = "\n## File Structure".to_string();
    let skel_empty = skel.len();
    for abs in &unique {
        if !skeleton_supported(abs) {
            continue;
        }
        let Ok(content) = read_contained_text(&project_root, abs) else { continue };
        let r = skeletonize_file(abs, &content);
        if !r.success {
            continue;
        }
        let blob = skeleton_blob(&project_root, abs, &r);
        let tokens = estimate_tokens(&blob);
        if tokens_used + tokens > budget {
            continue;
        }
        skel.push_str(&blob);
        tokens_used += tokens;
    }
    if skel.len() > skel_empty {
        sections.push(skel);
    }

    // Files that reference the symbols found.
    let mut all_symbols: IndexSet<String> = IndexSet::new();
    for r in &scoped {
        all_symbols.extend(defined_symbols(r).iter().filter_map(|v| v.as_str().map(String::from)));
    }
    if !all_symbols.is_empty() {
        let scope = resolve_scope(&project_root, None, &[], &[]).map_err(|e| Failure::Error(e.to_string()))?;
        let matches: Vec<Value> = all_symbols.iter().take(20).map(|symbol| json!({"kind": "referencedSymbol", "symbol": symbol})).collect();
        let groups = read_rows("context", &project_root, &scope, &["path"], Value::Array(matches), Some(5))?;
        let mut counts: IndexMap<String, u64> = IndexMap::new();
        for row in groups.iter().flatten() {
            let p = row.get("path").filter(|v| truthy(Some(*v))).map(|v| s(Some(v))).unwrap_or_default();
            if unique.contains(&p) {
                continue;
            }
            *counts.entry(p).or_insert(0) += 1;
        }
        let mut list: Vec<(String, u64)> = counts.into_iter().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1));
        if !list.is_empty() {
            let mut rel_section = vec!["\n## Related Files".to_string()];
            for (p, count) in list.iter().take(5) {
                rel_section.push(format!("{} — {count} shared symbol{}", rel(&project_root, p), if *count > 1 { "s" } else { "" }));
            }
            let text = rel_section.join("\n");
            if tokens_used + estimate_tokens(&text) <= budget {
                tokens_used += estimate_tokens(&text);
                sections.push(text);
            }
        }
    }

    sections.push(format!("\n(~{}/{} tokens used)", js_number(tokens_used), js_number(budget)));
    log(&sections.join("\n"));
    Ok(0)
}

/// One Key Functions blob: the chunk's lines with a header, and the
/// enclosing signature for a sub-chunk with no symbol of its own. `None`
/// when the file is outside the root or unreadable.
fn body_blob(root: &str, r: &Value) -> Option<String> {
    let abs = resolve_contained_path(root, &chunk_path(r), verify()).ok()?;
    let start = chunk_start_line(r);
    let end = chunk_end_line(r);
    let sym = first_symbol(r).unwrap_or_default();
    let parent = parent_symbol(r);
    let content = read_contained_text(root, &abs).ok()?;
    let lines: Vec<&str> = content.split('\n').collect();
    let (a, b) = slice_bounds(lines.len(), start, (end + 1.0).min(lines.len() as f64));
    let body = lines[a..b].join("\n");
    let mut enclosing = String::new();
    let mut label = sym.clone();
    if sym.is_empty() && !parent.is_empty() {
        label = format!("(in {parent})");
        if let Some((text, line)) = find_enclosing_signature(&lines, start, &parent) {
            enclosing = format!("{text}  // :{}\n// ...\n", line + 1);
        }
    }
    Some(format!("\n--- {}:{} {label} ---\n{enclosing}{body}", rel(root, &abs), js_number(start + 1.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &[&str] = &[
        "import * as fs from 'node:fs';",
        "",
        "export class Daemon {",
        "  private vectorDb: VectorDB | null = null;",
        "",
        "  async start(): Promise<void> {",
        "    // lots of body",
        "    this.heartbeat();",
        "  }",
        "",
        "  private heartbeat(): void {",
        "    // a sub-chunk might start here",
        "    const daemon = this; // mentions nothing relevant",
        "  }",
        "}",
    ];

    /// `tests/context-enclosing.test.ts`.
    #[test]
    fn enclosing_signature_matches_node() {
        assert_eq!(find_enclosing_signature(FILE, 11.0, "Daemon"), Some(("export class Daemon {".into(), 2)));
        let mut lines = FILE.to_vec();
        lines[7] = "    const d = new Daemon();";
        assert_eq!(find_enclosing_signature(&lines, 11.0, "Daemon"), Some(("const d = new Daemon();".into(), 7)));
        assert_eq!(find_enclosing_signature(FILE, 11.0, "Missing"), None);
        assert_eq!(find_enclosing_signature(FILE, 11.0, "a.b"), None);
        assert_eq!(find_enclosing_signature(FILE, 11.0, ""), None);
    }

    #[test]
    fn word_boundaries_are_ascii() {
        // JavaScript's \b sees é as a non-word character, so `éDaemon` has a
        // boundary before D; a Unicode \b would not.
        assert_eq!(find_enclosing_signature(&["class éDaemon {"], 1.0, "Daemon"), Some(("class éDaemon {".into(), 0)));
        assert_eq!(find_enclosing_signature(&["Daemon\u{FEFF}= 1"], 1.0, "Daemon"), Some(("Daemon\u{FEFF}= 1".into(), 0)));
        assert_eq!(find_enclosing_signature(&["Daemon\u{85}= 1"], 1.0, "Daemon"), None);
        assert_eq!(find_enclosing_signature(&["Daémon"], 1.0, "Daémon"), None);
    }

    #[test]
    fn limits_go_as_json_stringify_writes_them() {
        let huge = int_or(Some(&"9".repeat(400)), "10");
        assert!(huge.is_infinite());
        assert_eq!(limit_json(huge), Value::Null);
        assert_eq!(limit_json(10.0), json!(10));
        assert_eq!(limit_json(-5.0), json!(-5));
    }

    #[test]
    fn budgets_and_tokens() {
        assert_eq!(int_or(None, "4000"), 4000.0);
        assert_eq!(int_or(Some("0"), "4000"), 4000.0);
        assert_eq!(int_or(Some("x"), "4000"), 4000.0);
        assert_eq!(int_or(Some("-5"), "4000"), -5.0);
        assert_eq!(estimate_tokens("a — b"), 2.0);
        assert_eq!(slice_bounds(5, 2.0, 9.0), (2, 5));
        assert_eq!(slice_bounds(5, 7.0, 9.0), (5, 5));
        assert_eq!(slice_bounds(5, -2.0, 5.0), (3, 5));
    }
}
