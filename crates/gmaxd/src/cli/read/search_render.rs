//! `renderSearchOutput` (`src/commands/search-output.ts`) for a daemon
//! answer, with `outputSkeletons` (`search-skeletons.ts`): the skeleton the
//! answer carries, else one drawn here from the file.

use super::common::{flag, graph_work_note, num, opt_str, parse_int, read_utf8, resolve_contained_file, s};
use super::search_format::{
    format_agent_search_results, format_compact_table, format_text_results, group_results_by_project, js_len, result_count_header, result_path,
    to_compact_hits, to_text_results,
};
use super::search_libs::{extract_imports, extract_imports_from_content, pack_by_budget};
use crate::cli::footer::{format_index_state_footer, truthy};
use crate::cli::out::{self, js_number, log, to_fixed};
use crate::cli::parse::Invocation;
use crate::walk::node_path;
use indexmap::IndexSet;
use serde_json::Value;
use std::collections::HashMap;

/// `Number.parseFloat(s)`: the longest numeric prefix after leading
/// whitespace, NaN when there is none.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(super::common::js_space);
    let b = t.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return if b.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let digits_from = |mut j: usize| {
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        j
    };
    let int_end = digits_from(i);
    let mut end = int_end;
    let mut any = int_end > i;
    if end < b.len() && b[end] == b'.' {
        let frac_end = digits_from(end + 1);
        if frac_end > end + 1 || any {
            any = any || frac_end > end + 1;
            end = frac_end;
        }
    }
    if !any {
        return f64::NAN;
    }
    if end < b.len() && (b[end] == b'e' || b[end] == b'E') {
        let mut j = end + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let exp_end = digits_from(j);
        if exp_end > j {
            end = exp_end;
        }
    }
    t[..end].parse().unwrap_or(f64::NAN)
}

/// What one search prints, from the daemon's answer and the options.
pub struct Render<'a> {
    agent: bool,
    imports: bool,
    explain: bool,
    symbol: bool,
    skeleton: bool,
    compact: bool,
    plain: bool,
    content: bool,
    scores: bool,
    context_for_llm: bool,
    budget: Option<&'a str>,
    max_count: f64,
    pattern: &'a str,
    effective_root: &'a str,
    project_root: &'a str,
    cross_roots: Option<&'a Vec<(String, String)>>,
    index_state: Option<&'a Value>,
    graph: Option<&'a Value>,
    skeletons: Option<&'a Value>,
    data: Vec<Value>,
}

impl<'a> Render<'a> {
    /// The min-score and `--name` post-filters applied to the daemon's data.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        inv: &'a Invocation,
        resp: &'a Value,
        min_score: f64,
        name: Option<&crate::cli::js_regex::JsRegex>,
        pattern: &'a str,
        effective_root: &'a str,
        project_root: &'a str,
        cross_roots: Option<&'a Vec<(String, String)>>,
    ) -> Render<'a> {
        let mut data: Vec<Value> = resp
            .get("data")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter(|r| r.get("score").and_then(Value::as_f64).is_none_or(|sc| sc >= min_score)).cloned().collect())
            .unwrap_or_default();
        if let Some(re) = name {
            data.retain(|r| match r.get("defined_symbols") {
                Some(Value::Array(defs)) => defs.iter().any(|d| re.is_match(&s(Some(d)))),
                _ => false,
            });
        }
        let present = |k: &str| resp.get(k).filter(|v| !v.is_null());
        Render {
            agent: flag(inv, "agent"),
            imports: flag(inv, "imports"),
            explain: flag(inv, "explain"),
            symbol: flag(inv, "symbol"),
            skeleton: flag(inv, "skeleton"),
            compact: flag(inv, "compact"),
            plain: flag(inv, "plain"),
            content: flag(inv, "content"),
            scores: flag(inv, "scores"),
            context_for_llm: flag(inv, "contextForLlm"),
            budget: opt_str(inv, "budget"),
            max_count: parse_int(opt_str(inv, "m").unwrap_or("5")),
            pattern,
            effective_root,
            project_root,
            cross_roots,
            index_state: present("indexState"),
            graph: present("graph"),
            skeletons: present("skeletons"),
            data,
        }
    }

    /// The files `outputSkeletons` would show: distinct `metadata.path`
    /// strings, at most `limit` (`parseInt(m)`; NaN never stops it).
    fn skeleton_files(&self) -> Vec<String> {
        let mut files: IndexSet<String> = IndexSet::new();
        for r in &self.data {
            if let Some(p) = r.get("metadata").and_then(|m| m.get("path")).and_then(Value::as_str) {
                files.insert(p.to_string());
                if (files.len() as f64) >= self.max_count {
                    break;
                }
            }
        }
        files.into_iter().collect()
    }

    fn precomputed(&self, abs: &str, file: &str) -> Option<String> {
        let get = |k: &str| self.skeletons.and_then(|m| m.get(k)).filter(|v| truthy(Some(v))).map(|v| s(Some(v)));
        get(abs).or_else(|| get(file))
    }
}

fn no_matches() -> i32 {
    log("No matches found.");
    log("\nTry: broaden your query, use fewer keywords, or check `gmax status` to verify the project is indexed.");
    1
}

/// `getImportsForRoot(root)`, cached per file.
struct Imports<'a> {
    on: bool,
    root: &'a str,
    cache: HashMap<String, String>,
}

impl Imports<'_> {
    fn get(&mut self, indexed: &str) -> String {
        if !self.on || indexed.is_empty() {
            return String::new();
        }
        let Some(abs) = resolve_contained_file(self.root, indexed) else { return String::new() };
        self.cache.entry(abs.clone()).or_insert_with(|| extract_imports(&abs)).clone()
    }
}

/// `file.startsWith(root) ? file.slice(root.length + 1) : file`.
fn strip_root(file: &str, root: &str) -> String {
    match file.strip_prefix(root) {
        Some(rest) => rest.chars().skip(1).collect(),
        None => file.to_string(),
    }
}

fn agent_results(r: &Render, data: &[Value], root: &str) -> String {
    let mut imports = Imports { on: r.imports, root, cache: HashMap::new() };
    let mut f = |p: &str| imports.get(p);
    let hook: Option<&mut dyn FnMut(&str) -> String> = if r.imports { Some(&mut f) } else { None };
    format_agent_search_results(data, root, r.pattern, r.explain, hook)
}

/// `renderSearchOutput`: the exit code and the post-filter count.
pub fn render(r: &Render) -> (i32, usize) {
    if !r.agent
        && let Some(footer) = format_index_state_footer(r.index_state, false)
    {
        out::warn(&footer);
    }
    let count = r.data.len();
    if let Some(roots) = r.cross_roots {
        return (render_cross(r, roots), count);
    }
    if r.agent {
        let mut code = 0;
        if r.data.is_empty() {
            log("(none)");
            code = 1;
        } else {
            log(&agent_results(r, &r.data, r.effective_root));
        }
        if r.symbol && !r.data.is_empty() {
            agent_graph(r);
        }
        if let Some(footer) = format_index_state_footer(r.index_state, true) {
            log(&footer);
        }
        return (code, count);
    }
    if r.skeleton {
        return (output_skeletons(r), count);
    }
    if r.data.is_empty() {
        return (no_matches(), count);
    }
    if r.compact {
        log(&format_compact_table(&to_compact_hits(&r.data), r.project_root, r.pattern, out::is_tty(1), r.plain));
        return (0, count);
    }
    if r.context_for_llm {
        context_for_llm(r);
        return (0, count);
    }
    log(&result_count_header(&r.data, r.max_count));
    log("");
    if r.imports {
        let mut imports = Imports { on: true, root: r.effective_root, cache: HashMap::new() };
        let mut seen: IndexSet<String> = IndexSet::new();
        for d in &r.data {
            let abs = result_path(d);
            if !abs.is_empty() && seen.insert(abs.clone()) {
                let text = imports.get(&abs);
                if !text.is_empty() {
                    log(&format!("--- imports: {} ---\n{text}\n", strip_root(&abs, r.effective_root)));
                }
            }
        }
    }
    log(&format_text_results(&to_text_results(&r.data), r.pattern, r.project_root, r.content, r.scores));
    if r.explain {
        for d in &r.data {
            if let Some(b) = d.get("scoreBreakdown").filter(|b| truthy(Some(b))) {
                let rel = strip_root(&result_path(d), r.project_root);
                let f = |k: &str, n: usize| to_fixed(num(b.get(k)), n);
                log(&format!(
                    "  [explain {rel}] rerank={}  fused={}  boost={}x  final={}",
                    f("rerank", 3),
                    f("fused", 3),
                    f("boost", 2),
                    f("normalized", 3)
                ));
            }
        }
    }
    if r.symbol {
        human_graph(r);
    }
    (0, count)
}

fn render_cross(r: &Render, roots: &[(String, String)]) -> i32 {
    let emit_footer = || {
        if let Some(footer) = format_index_state_footer(r.index_state, r.agent) {
            if r.agent { log(&footer) } else { out::warn(&footer) }
        }
    };
    if r.data.is_empty() {
        log(if r.agent { "(none)" } else { "No matches found." });
        emit_footer();
        return 1;
    }
    let mut blocks = vec![];
    for g in group_results_by_project(&r.data, roots) {
        let body = if r.agent {
            agent_results(r, &g.items, &g.root)
        } else if r.compact {
            format_compact_table(&to_compact_hits(&g.items), &g.root, r.pattern, out::is_tty(1), r.plain)
        } else {
            format_text_results(&to_text_results(&g.items), r.pattern, &g.root, r.content, r.scores)
        };
        let header = if r.agent { format!("## {} ({})", g.name, g.items.len()) } else { format!("=== {} ({}) ===", g.name, g.items.len()) };
        blocks.push(format!("{header}\n{body}"));
    }
    log(&blocks.join("\n\n"));
    emit_footer();
    0
}

fn line_of(v: Option<&Value>) -> String {
    js_number(num(v) + 1.0)
}

/// The `--agent --symbol` call graph lines; nothing without a graph.
fn agent_graph(r: &Render) {
    let Some(graph) = r.graph else { return };
    if truthy(graph.get("center")) {
        log("---");
        for t in graph.get("callerTree").and_then(Value::as_array).into_iter().flatten() {
            let node = t.get("node");
            let file = s(node.and_then(|n| n.get("file")));
            log(&format!("<- {} {}:{}", s(node.and_then(|n| n.get("symbol"))), strip_root(&file, r.effective_root), line_of(node.and_then(|n| n.get("line")))));
        }
        for c in graph.get("callees").and_then(Value::as_array).into_iter().flatten().take(10) {
            if truthy(c.get("file")) {
                log(&format!("-> {} {}:{}", s(c.get("symbol")), strip_root(&s(c.get("file")), r.effective_root), line_of(c.get("line"))));
            }
        }
    }
    log(&format!("# {}", graph_work_note(graph.get("work"))));
}

/// The human `--symbol` call graph block; nothing without a graph.
fn human_graph(r: &Render) {
    let Some(graph) = r.graph else { return };
    let root = r.effective_root;
    let list = |k: &str| graph.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(center) = graph.get("center").filter(|c| truthy(Some(c))) {
        let center_file = s(center.get("file"));
        let mut lines = vec!["\n--- Call graph ---".to_string()];
        lines.push(format!("{} [{}] {}:{}", s(center.get("symbol")), s(center.get("role")), node_path::relative(root, &center_file), line_of(center.get("line"))));
        let importers: Vec<String> = list("importers").iter().map(|p| s(Some(p))).filter(|p| *p != center_file).collect();
        if !importers.is_empty() {
            lines.push("Imported by:".into());
            for imp in importers.iter().take(10) {
                lines.push(format!("  {}", node_path::relative(root, imp)));
            }
        }
        let callers = list("callerTree");
        if !callers.is_empty() {
            lines.push("Callers:".into());
            for t in &callers {
                let node = t.get("node");
                lines.push(format!(
                    "  <- {} {}:{}",
                    s(node.and_then(|n| n.get("symbol"))),
                    node_path::relative(root, &s(node.and_then(|n| n.get("file")))),
                    line_of(node.and_then(|n| n.get("line")))
                ));
            }
        }
        let callees = list("callees");
        if !callees.is_empty() {
            lines.push("Calls:".into());
            for c in callees.iter().take(15) {
                if truthy(c.get("file")) {
                    lines.push(format!("  -> {} {}:{}", s(c.get("symbol")), node_path::relative(root, &s(c.get("file"))), line_of(c.get("line"))));
                } else {
                    lines.push(format!("  -> {} (not indexed)", s(c.get("symbol"))));
                }
            }
        }
        log(&lines.join("\n"));
    }
    log(&graph_work_note(graph.get("work")));
}

/// `outputSkeletons`: for each file, the skeleton the answer carries (the
/// daemon's, or the store's for an in-process search), else
/// `Skeletonizer.skeletonizeFile` on the file as `readFileSync` reads it.
fn output_skeletons(r: &Render) -> i32 {
    output_skeleton_files(&r.skeleton_files(), r.project_root, |abs, f| r.precomputed(abs, f))
}

/// `outputSkeletons(files, projectRoot, ...)` over the files it picked.
pub(super) fn output_skeleton_files(files: &[String], project_root: &str, precomputed: impl Fn(&str, &str) -> Option<String>) -> i32 {
    if files.is_empty() {
        log("No skeleton matches found.");
        log("\nTry: broaden your query, or use `gmax skeleton <path>` to view a specific file's structure.");
        return 1;
    }
    for f in files {
        let unreadable = || format!("// File not readable: {f}");
        let skeleton = match resolve_contained_file(project_root, f) {
            None => unreadable(),
            Some(abs) => precomputed(&abs, f)
                .or_else(|| read_utf8(&abs).map(|content| super::skeleton::skeletonize_file(&abs, &content).skeleton))
                .unwrap_or_else(unreadable),
        };
        log(&skeleton);
        log("");
    }
    0
}

/// The first of `keys` that is neither null nor missing.
fn first_of<'v>(r: &'v Value, keys: &[&str], gm_key: &str) -> Option<&'v Value> {
    keys.iter()
        .find_map(|k| r.get(*k).filter(|v| !v.is_null()))
        .or_else(|| r.get("generated_metadata").and_then(|g| g.get(gm_key)).filter(|v| !v.is_null()))
}

/// The `--context-for-llm` view: each hit's body and imports, packed into
/// the token budget.
fn context_for_llm(r: &Render) {
    let budget = {
        let b = parse_int(r.budget.unwrap_or("8000"));
        if b.is_nan() || b == 0.0 { 8000.0 } else { b }
    };
    log(&result_count_header(&r.data, r.max_count));
    let real_root = std::fs::canonicalize(node_path::resolve(r.project_root)).map(|p| p.to_string_lossy().into_owned());
    let n = r.data.len() as f64;
    let candidates: Vec<(String, f64, f64)> = r
        .data
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let indexed = result_path(d);
            let start = first_of(d, &["startLine", "start_line"], "start_line").map(|v| num(Some(v))).unwrap_or(0.0);
            let end = first_of(d, &["endLine", "end_line"], "end_line").map(|v| num(Some(v))).unwrap_or(start);
            let role = match d.get("role") {
                Some(v) if truthy(Some(v)) => s(Some(v)),
                _ => "IMPLEMENTATION".into(),
            };
            let symbol = d.get("defined_symbols").and_then(Value::as_array).and_then(|a| a.first()).map(|v| s(Some(v))).unwrap_or_default();
            let mut rel = "(invalid indexed path)".to_string();
            let read = (|| {
                let abs = resolve_contained_file(r.project_root, &indexed)?;
                rel = node_path::relative(real_root.as_ref().ok()?, &abs);
                let content = read_utf8(&abs)?;
                let all: Vec<&str> = content.split('\n').collect();
                let body = super::peek::js_slice(&all, start, (end + 1.0).min(all.len() as f64)).join("\n");
                let imports = extract_imports_from_content(&content);
                let mut blob = vec![format!(
                    "--- {rel}:{}{} [{role}] ---",
                    js_number(start + 1.0),
                    if symbol.is_empty() { String::new() } else { format!(" {symbol}") }
                )];
                if !imports.is_empty() {
                    blob.extend(["[imports]".to_string(), imports, String::new()]);
                }
                blob.extend(["[body]".to_string(), body]);
                Some(blob.join("\n"))
            })();
            let blob = read.unwrap_or_else(|| format!("--- {rel} (file not readable) ---"));
            let score = d.get("score").and_then(Value::as_f64).unwrap_or((n - idx as f64) / n);
            let tokens = (js_len(&blob) as f64 / 4.0).ceil();
            (blob, tokens, score)
        })
        .collect();
    let pack = pack_by_budget(&candidates.iter().map(|c| (c.1, c.2)).collect::<Vec<_>>(), budget);
    for &i in &pack.selected {
        log(&format!("\n{}", candidates[i].0));
    }
    if pack.dropped > 0 {
        log(&format!(
            "\n(budget: ~{}/{} tokens, {} lower-density result{} not shown)",
            js_number(pack.tokens_used),
            js_number(budget),
            pack.dropped,
            if pack.dropped > 1 { "s" } else { "" }
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_float_takes_the_numeric_prefix() {
        assert_eq!(parse_float("0.9"), 0.9);
        assert_eq!(parse_float("  2abc"), 2.0);
        assert_eq!(parse_float(".5"), 0.5);
        assert_eq!(parse_float("5."), 5.0);
        assert_eq!(parse_float("1e3x"), 1000.0);
        assert_eq!(parse_float("1e"), 1.0);
        assert_eq!(parse_float("-Infinity"), f64::NEG_INFINITY);
        assert!(parse_float("x").is_nan());
        assert!(parse_float(".").is_nan());
    }

    #[test]
    fn strip_root_slices_one_past_the_root() {
        assert_eq!(strip_root("/r/src/a.ts", "/r"), "src/a.ts");
        assert_eq!(strip_root("/other/a.ts", "/r"), "/other/a.ts");
    }
}
