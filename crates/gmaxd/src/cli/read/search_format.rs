//! Search result formatting: `toTextResults`, `formatTextResults` (its plain
//! form, the only one search uses), `compact-results.ts`,
//! `agent-search-formatter.ts`, `doc-status.ts` and `groupResultsByProject`.

use super::common::{num, read_utf8, resolve_contained_file, trim};
use super::peek::js_slice;
use crate::cli::out::{js_number, to_fixed};
use crate::walk::node_path;
use indexmap::{IndexMap, IndexSet};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

// ---------- JavaScript string helpers ----------

/// `s.length`: UTF-16 code units.
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s.slice(0, n)` in UTF-16 code units; a split pair becomes U+FFFD, as
/// Node writes a lone surrogate.
pub fn js_prefix(s: &str, n: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

fn trim_end(s: &str) -> &str {
    s.trim_end_matches(super::common::js_space)
}

fn upper(s: &str) -> String {
    s.to_uppercase()
}

/// `path.isAbsolute(p) ? path.relative(root, p) : p`.
fn rel_if_absolute(root: &str, p: &str) -> String {
    if node_path::is_absolute(p) { node_path::relative(root, p) } else { p.to_string() }
}

/// `n.toFixed(d)` for a JSON value (`undefined` reads as NaN).
fn fixed(v: Option<&Value>, d: usize) -> String {
    to_fixed(num(v), d)
}

fn str_of(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

/// `r.path ?? r.metadata?.path`, a string or "".
pub fn result_path(r: &Value) -> String {
    let p = match r.get("path") {
        Some(v) if !v.is_null() => Some(v),
        _ => r.get("metadata").and_then(|m| m.get("path")).filter(|v| !v.is_null()),
    };
    p.map(|v| super::common::s(Some(v))).unwrap_or_default()
}

// ---------- doc-status.ts ----------

/// `docStatusTag`: ` [ARCHIVED]` for a non-empty string status.
pub fn doc_status_tag(status: Option<&Value>) -> String {
    match str_of(status) {
        Some(s) if !s.is_empty() => format!(" [{}]", upper(s)),
        _ => String::new(),
    }
}

/// `appliedArchiveFactor`: the archive factor when it lowered the score.
fn applied_archive_factor(b: &Value) -> Option<String> {
    match b.get("archive") {
        Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f < 1.0) => Some(to_fixed(n.as_f64().unwrap_or(0.0), 2)),
        _ => None,
    }
}

// ---------- compact-results.ts ----------

fn lines_of(r: &Value) -> (f64, f64) {
    let gm = r.get("generated_metadata");
    let field = |k: &str| gm.and_then(|g| g.get(k)).and_then(Value::as_f64);
    let start = field("start_line").unwrap_or(0.0);
    let end = field("end_line").unwrap_or_else(|| {
        let n = match gm.and_then(|g| g.get("num_lines")) {
            None | Some(Value::Null) => 1.0,
            v => num(v),
        };
        start + (n - 1.0).max(0.0)
    });
    (start, end)
}

fn metadata_path(r: &Value) -> String {
    str_of(r.get("metadata").and_then(|m| m.get("path"))).unwrap_or("Unknown path").to_string()
}

pub struct TextResult {
    pub path: String,
    pub score: Option<Value>,
    pub content: String,
    pub chunk_type: String,
    pub start_line: f64,
    pub doc_status: Option<Value>,
}

/// `toTextResults`.
pub fn to_text_results(data: &[Value]) -> Vec<TextResult> {
    data.iter()
        .map(|r| {
            let (start, _) = lines_of(r);
            TextResult {
                path: metadata_path(r),
                score: r.get("score").cloned(),
                content: match r.get("text") {
                    Some(Value::String(t)) => t.clone(),
                    Some(v) if super::super::footer::truthy(Some(v)) => super::common::s(Some(v)),
                    _ => String::new(),
                },
                chunk_type: str_of(r.get("generated_metadata").and_then(|g| g.get("type"))).unwrap_or("").to_string(),
                start_line: start,
                doc_status: r.get("docStatus").cloned(),
            }
        })
        .collect()
}

pub struct CompactHit {
    path: String,
    range: String,
    start_line: f64,
    role: Option<String>,
    confidence: Option<String>,
    score: Option<f64>,
    defined: Vec<String>,
    summary: Option<String>,
    doc_status: Option<String>,
}

/// `toCompactHits` (the preview is never printed, so it is not built).
pub fn to_compact_hits(data: &[Value]) -> Vec<CompactHit> {
    data.iter()
        .map(|c| {
            let (start, end) = lines_of(c);
            let defined = match c.get("defined_symbols") {
                Some(Value::Array(a)) => a.iter().take(3).map(|v| super::common::s(Some(v))).collect(),
                Some(Value::String(s)) => vec![s.clone()],
                _ => vec![],
            };
            CompactHit {
                path: metadata_path(c),
                range: format!("{}-{}", js_number(start + 1.0), js_number(end + 1.0)),
                start_line: start,
                role: str_of(c.get("role")).map(String::from),
                confidence: str_of(c.get("confidence")).map(String::from),
                score: c.get("score").and_then(Value::as_f64),
                defined,
                summary: str_of(c.get("summary")).map(String::from),
                doc_status: str_of(c.get("docStatus")).filter(|s| !s.is_empty()).map(String::from),
            }
        })
        .collect()
}

fn compact_role_name(role: Option<&str>) -> String {
    match role {
        None | Some("") => "UNK".into(),
        Some(r) if r.starts_with("ORCH") => "ORCH".into(),
        Some(r) if r.starts_with("DEF") => "DEF".into(),
        Some(r) if r.starts_with("IMP") => "IMPL".into(),
        Some(r) => upper(&js_prefix(r, 4)),
    }
}

fn compact_role(h: &CompactHit) -> String {
    let role = compact_role_name(h.role.as_deref());
    match &h.doc_status {
        Some(d) => format!("{role} {}", upper(&js_prefix(d, 4))),
        None => role,
    }
}

fn compact_conf(conf: Option<&str>) -> &'static str {
    let Some(c) = conf.filter(|c| !c.is_empty()) else { return "U" };
    let c = upper(c);
    if c.starts_with('H') {
        "H"
    } else if c.starts_with('M') {
        "M"
    } else if c.starts_with('L') {
        "L"
    } else {
        "U"
    }
}

/// `compactScore`: 3 decimals, a leading `0` dropped, an all-zero fraction
/// dropped (`/\.?0+$/` keeps other trailing zeros).
pub fn compact_score(score: Option<f64>) -> String {
    let Some(v) = score else { return String::new() };
    let mut s = to_fixed(v, 3);
    if let Some(rest) = s.strip_prefix("0.") {
        s = format!(".{rest}");
    }
    let zeros = s.len() - s.trim_end_matches('0').len();
    if zeros > 0 && s[..s.len() - zeros].ends_with('.') {
        s.truncate(s.len() - zeros - 1);
    }
    s
}

fn truncate_end(s: &str, max: usize) -> String {
    if js_len(s) <= max {
        return s.to_string();
    }
    if max <= 3 {
        return js_prefix(s, max);
    }
    format!("{}...", js_prefix(s, max - 3))
}

fn pad_r(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(js_len(s))))
}

fn pad_l(s: &str, w: usize) -> String {
    format!("{}{s}", " ".repeat(w.saturating_sub(js_len(s))))
}

fn compact_tsv(hits: &[CompactHit], root: &str, query: &str) -> String {
    let mut lines = vec![format!("gmax hits\tquery={query}\tcount={}", hits.len()), "path\tlines\tscore\trole\tconf\tdefined\tsummary".to_string()];
    for h in hits {
        lines.push(
            [
                rel_if_absolute(root, &h.path),
                h.range.clone(),
                compact_score(h.score),
                compact_role(h),
                compact_conf(h.confidence.as_deref()).to_string(),
                h.defined.join(","),
                h.summary.clone().unwrap_or_default(),
            ]
            .join("\t"),
        );
    }
    lines.join("\n")
}

fn compact_pretty(hits: &[CompactHit], root: &str, query: &str, term_width: usize) -> String {
    let dim = |s: &str| format!("\x1b[90m{s}\x1b[0m");
    let bold = |s: &str| format!("\x1b[1m{s}\x1b[0m");
    let (w_lines, w_score, w_conf, w_def, gutters) = (9, 6, 1, 20, 5);
    let w_role = hits.iter().map(|h| js_len(&compact_role(h))).max().unwrap_or(0).max(4);
    let fixed = w_lines + w_score + w_role + w_conf + w_def + gutters;
    let w_path = (term_width as i64 - fixed as i64).clamp(24, 64) as usize;
    let cols = [pad_r("path", w_path), pad_r("lines", w_lines), pad_l("score", w_score), pad_r("role", w_role), pad_r("c", w_conf), pad_r("defined", w_def)].join(" ");
    let mut out = vec![bold(&format!("gmax hits  count={}  query=\"{query}\"", hits.len())), dim(&cols)];
    for h in hits {
        let defs = h.defined.join(",");
        let defs = if defs.is_empty() { "-".to_string() } else { defs };
        let display = format!("{}:{}", rel_if_absolute(root, &h.path), js_number(h.start_line + 1.0));
        out.push(
            [
                pad_r(&display, w_path),
                pad_r(&h.range, w_lines),
                pad_l(&compact_score(h.score), w_score),
                pad_r(&compact_role(h), w_role),
                pad_r(compact_conf(h.confidence.as_deref()), w_conf),
                pad_r(&truncate_end(&defs, w_def), w_def),
            ]
            .join(" "),
        );
    }
    out.join("\n")
}

/// `process.stdout.columns` on a TTY: the window's width, 0 included, or
/// `undefined` when the size cannot be read.
fn stdout_columns() -> Option<usize> {
    crate::sys::term::window_size(1).map(|(cols, _)| cols)
}

/// `formatCompactTable(hits, root, query, {isTTY, plain})`.
pub fn format_compact_table(hits: &[CompactHit], root: &str, query: &str, tty: bool, plain: bool) -> String {
    if hits.is_empty() {
        return "No matches found.".into();
    }
    if !tty || plain {
        return compact_tsv(hits, root, query);
    }
    let width = stdout_columns().unwrap_or(120).max(80);
    compact_pretty(hits, root, query, width)
}

/// `resultCountHeader(results, maxCount)`; `max_count` may be NaN.
pub fn result_count_header(results: &[Value], max_count: f64) -> String {
    let files: IndexSet<String> = results.iter().map(result_path).filter(|p| !p.is_empty()).collect();
    let n = results.len();
    let showing = if (n as f64) < max_count { n.to_string() } else { format!("top {n}") };
    format!(
        "Found {n} match{} (showing {showing}) across {} file{}",
        if n == 1 { "" } else { "es" },
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    )
}

// ---------- utils/formatter.ts, plain ----------

const DIM_ELLIPSIS: &str = "\x1b[2m ...\x1b[22m";
const NOISE_PREFIXES: [&str; 7] = ["File:", "Top comments:", "Preamble:", "(anchor)", "Imports:", "Exports:", "---"];

/// `cleanSnippetLines`.
fn clean_snippet_lines(snippet: &str) -> Vec<String> {
    snippet
        .split('\n')
        .map(|line| {
            let next = trim_end(line);
            match next.find("File:") {
                Some(i) => trim_end(&next[..i]).to_string(),
                None => next.to_string(),
            }
        })
        .filter(|line| {
            let t = trim(line);
            !t.is_empty() && !NOISE_PREFIXES.iter().any(|p| t.starts_with(p))
        })
        .map(|line| if js_len(&line) <= 140 { line } else { format!("{}{DIM_ELLIPSIS}", js_prefix(&line, 140)) })
        .collect()
}

static TEST_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|/)(__tests__|tests?|specs?)(/|$)").unwrap());
static TEST_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(test|spec)\.[cm]?[jt]sx?$").unwrap());

/// `formatTextResults(results, query, root, {isPlain: true, content, showScores})`.
pub fn format_text_results(results: &[TextResult], query: &str, root: &str, content: bool, show_scores: bool) -> String {
    if results.is_empty() {
        return format!("gmax: No results found for \"{query}\".");
    }
    let file_count = results.iter().map(|r| r.path.as_str()).collect::<IndexSet<_>>().len();
    let mut output = String::new();
    for item in results {
        let rel = node_path::relative(root, &item.path);
        let line = (item.start_line + 1.0).max(1.0);
        let mut tags = vec![];
        if ["function", "class", "method"].iter().any(|k| item.chunk_type.contains(k)) {
            tags.push("Definition");
        }
        if TEST_DIR.is_match(&rel) || TEST_FILE.is_match(&rel) {
            tags.push("Test");
        }
        let tag_str = if tags.is_empty() { String::new() } else { format!(" [{}]", tags.join(",")) };
        let mut lines = clean_snippet_lines(&item.content);
        if !content && lines.len() > 20 {
            let more = lines.len() - 20;
            lines.truncate(20);
            lines.push(format!("... (+{more} more lines)"));
        }
        let score_str = if show_scores { format!(" \x1b[2m(score: {})\x1b[22m", fixed(item.score.as_ref(), 3)) } else { String::new() };
        output.push_str(&format!("{rel}:{}{score_str}{tag_str}{}\n", js_number(line), doc_status_tag(item.doc_status.as_ref())));
        for ln in &lines {
            output.push_str(&format!("  {ln}\n"));
        }
        output.push('\n');
    }
    output.push_str(&format!("gmax results ({} matches across {file_count} files)", results.len()));
    trim(&output).to_string()
}

// ---------- agent-search-formatter.ts ----------

fn defined_symbols(r: &Value) -> Vec<String> {
    let raw = match r.get("defined_symbols") {
        Some(v) if !v.is_null() => Some(v),
        _ => r.get("definedSymbols"),
    };
    match raw {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
        _ => vec![],
    }
}

/// The first of `keys` that is neither null nor missing, as `Number(x)`.
fn first_number(r: &Value, keys: &[&str], gm_key: &str, fallback: f64) -> f64 {
    for k in keys {
        if let Some(v) = r.get(*k).filter(|v| !v.is_null()) {
            return num(Some(v));
        }
    }
    match r.get("generated_metadata").and_then(|g| g.get(gm_key)).filter(|v| !v.is_null()) {
        Some(v) => num(Some(v)),
        None => fallback,
    }
}

fn chunk_start_line(r: &Value) -> f64 {
    let n = first_number(r, &["startLine", "start_line"], "start_line", 0.0) + 1.0;
    if n.is_nan() { n } else { n.max(1.0) }
}

fn is_comment(t: &str) -> bool {
    t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') || t.starts_with('#')
}

/// `firstSignatureLine`.
fn first_signature_line(lines: &[&str]) -> Option<usize> {
    lines.iter().position(|line| {
        let t = trim(line);
        if t.is_empty() || js_len(t) < 5 {
            return false;
        }
        if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            return false;
        }
        if t.starts_with("import ") || t.starts_with('#') || t.starts_with("File:") {
            return false;
        }
        if t == "{" || t == "}" {
            return false;
        }
        if t.starts_with(['.', ')', ',', ';', ':', '}', ']', '|', '&', '(', '+', '`', '\'', '"', '!', '~']) {
            return false;
        }
        !(t.starts_with("} ") || t.starts_with("- ") || t.starts_with("..."))
    })
}

const QUERY_STOPWORDS: [&str; 25] = [
    "the", "and", "for", "with", "that", "this", "from", "into", "where", "when", "how", "what", "does", "not", "are", "was", "has", "have", "its", "all", "can",
    "use", "uses", "using", "code",
];

/// `extractQueryTerms`.
pub fn extract_query_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let terms: IndexSet<String> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .filter(|t| js_len(t) >= 3 && !QUERY_STOPWORDS.contains(t))
        .map(String::from)
        .collect();
    terms.into_iter().collect()
}

fn truncate_hint(line: &str) -> String {
    if js_len(line) > 120 { format!("{}...", js_prefix(line, 117)) } else { line.to_string() }
}

/// `queryMatchingLine`.
fn query_matching_line(lines: &[&str], terms: &[String]) -> Option<usize> {
    if terms.is_empty() {
        return None;
    }
    let (mut best, mut best_score, mut best_comment) = (None, 0, true);
    for (i, line) in lines.iter().enumerate() {
        let t = trim(line);
        if t.is_empty() || js_len(t) < 5 || t.starts_with("import ") || t.starts_with("File:") || t == "{" || t == "}" {
            continue;
        }
        let lower = t.to_lowercase();
        let score = terms.iter().filter(|term| lower.contains(term.as_str())).count();
        if score == 0 {
            continue;
        }
        let comment = is_comment(t);
        if score > best_score || (score == best_score && best_comment && !comment) {
            best = Some(i);
            best_score = score;
            best_comment = comment;
        }
    }
    best
}

/// `hintFor`: the line to show for a hit and its 1-based number.
fn hint_for(r: &Value, terms: &[String], source: Option<&[&str]>) -> (String, f64) {
    let start = chunk_start_line(r);
    let num_lines = match r.get("generated_metadata").and_then(|g| g.get("num_lines")) {
        None | Some(Value::Null) => 1.0,
        v => num(v),
    };
    let end = first_number(r, &["endLine", "end_line"], "end_line", start - 1.0 + (num_lines - 1.0).max(0.0));
    let raw = match r.get("content").filter(|v| !v.is_null()).or_else(|| r.get("text").filter(|v| !v.is_null())) {
        Some(v) => super::common::s(Some(v)),
        None => String::new(),
    };
    let raw_lines: Vec<&str> = raw.split('\n').collect();
    let rich = raw_lines.iter().any(|l| l.starts_with("File:"));
    let lines: Vec<&str> = match source {
        Some(src) => js_slice(src, start - 1.0, end + 1.0),
        None if rich => vec![],
        None => js_slice(&raw_lines, 0.0, end - start + 2.0),
    };
    let index = query_matching_line(&lines, terms)
        .or_else(|| first_signature_line(&lines))
        .or_else(|| lines.iter().position(|l| !trim(l).is_empty() && !is_comment(trim(l))))
        .or_else(|| lines.iter().position(|l| !trim(l).is_empty()));
    match index {
        None => (String::new(), start),
        Some(i) => (truncate_hint(trim(lines[i])), start + i as f64),
    }
}

fn explain_suffix(r: &Value, enabled: bool) -> String {
    let Some(b) = r.get("scoreBreakdown").filter(|b| enabled && super::super::footer::truthy(Some(b))) else { return String::new() };
    let archive = applied_archive_factor(b).map(|a| format!("archive={a}x,")).unwrap_or_default();
    format!(
        "\texplain:rerank={},fused={},boost={}x,{archive}score={}",
        fixed(b.get("rerank"), 3),
        fixed(b.get("fused"), 3),
        fixed(b.get("boost"), 2),
        fixed(b.get("normalized"), 3)
    )
}

/// `formatAgentSearchResults(results, projectRoot, {includeImports, query,
/// getImportsForFile, explain})`.
pub fn format_agent_search_results(
    results: &[Value],
    root: &str,
    query: &str,
    explain: bool,
    mut imports_for: Option<&mut dyn FnMut(&str) -> String>,
) -> String {
    if results.is_empty() {
        return "(none)".into();
    }
    let terms = extract_query_terms(query);
    let mut groups: IndexMap<String, Vec<&Value>> = IndexMap::new();
    for r in results {
        let p = match r.get("path").filter(|v| super::super::footer::truthy(Some(v))) {
            Some(v) => super::common::s(Some(v)),
            None => match r.get("metadata").and_then(|m| m.get("path")).filter(|v| super::super::footer::truthy(Some(v))) {
                Some(v) => super::common::s(Some(v)),
                None => String::new(),
            },
        };
        groups.entry(p).or_default().push(r);
    }
    let mut lines: Vec<String> = vec![];
    for (abs, members) in &groups {
        let rel = if abs.is_empty() { String::new() } else { rel_if_absolute(root, abs) };
        let text = resolve_contained_file(root, abs).and_then(|f| read_utf8(&f));
        let source: Option<Vec<&str>> = text.as_deref().map(|t| t.split('\n').collect());
        if !abs.is_empty()
            && let Some(f) = imports_for.as_mut()
        {
            let imports = f(abs);
            if !imports.is_empty() {
                lines.push(format!("[imports {rel}] {}", imports.split('\n').collect::<Vec<_>>().join(" | ")));
            }
        }
        let grouped = members.len() > 1;
        if grouped {
            lines.push(format!("{rel} ({} hits):{}", members.len(), doc_status_tag(members[0].get("docStatus"))));
        }
        for r in members {
            let symbol = defined_symbols(r).into_iter().next().unwrap_or_default();
            let role = upper(&js_prefix(&match r.get("role") {
                None | Some(Value::Null) => String::new(),
                v => super::common::s(v),
            }, 4));
            let score = match r.get("score") {
                Some(Value::Number(n)) => format!("\ts={}", to_fixed(n.as_f64().unwrap_or(0.0), 3)),
                _ => String::new(),
            };
            let (hint, line) = hint_for(r, &terms, source.as_deref());
            let locator = if grouped { format!("  :{}", js_number(line)) } else { format!("{rel}:{}", js_number(line)) };
            lines.push(format!(
                "{locator}{score}{}{}{}{}{}",
                if symbol.is_empty() { String::new() } else { format!(" {symbol}") },
                if role.is_empty() { String::new() } else { format!(" [{role}]") },
                doc_status_tag(r.get("docStatus")),
                if hint.is_empty() { String::new() } else { format!(" — {hint}") },
                explain_suffix(r, explain)
            ));
        }
    }
    lines.join("\n")
}

// ---------- cross-project.ts ----------

pub struct ProjectGroup {
    pub name: String,
    pub root: String,
    pub items: Vec<Value>,
}

/// `groupResultsByProject(results, roots, getPath)`: buckets by the longest
/// owning root, in first-seen order.
pub fn group_results_by_project(results: &[Value], roots: &[(String, String)]) -> Vec<ProjectGroup> {
    let mut buckets: IndexMap<String, ProjectGroup> = IndexMap::new();
    for r in results {
        let p = result_path(r);
        let mut best: Option<&(String, String)> = None;
        let mut best_len: i64 = -1;
        for pair in roots {
            let prefix = if pair.0.ends_with('/') { pair.0.clone() } else { format!("{}/", pair.0) };
            if (p == pair.0 || p.starts_with(&prefix)) && prefix.len() as i64 > best_len {
                best = Some(pair);
                best_len = prefix.len() as i64;
            }
        }
        let key = best.map(|b| b.0.clone()).unwrap_or_else(|| "(unknown)".into());
        buckets
            .entry(key)
            .or_insert_with(|| ProjectGroup {
                name: best.map(|b| b.1.clone()).unwrap_or_else(|| "(unknown)".into()),
                root: best.map(|b| b.0.clone()).unwrap_or_default(),
                items: vec![],
            })
            .items
            .push(r.clone());
    }
    buckets.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_scores_follow_the_regex() {
        let c = |v: f64| compact_score(Some(v));
        assert_eq!(c(1.0), "1");
        assert_eq!(c(0.5), ".500");
        assert_eq!(c(0.0), "");
        assert_eq!(c(1.25), "1.250");
        assert_eq!(c(10.0), "10");
        assert_eq!(c(0.1234), ".123");
        assert_eq!(compact_score(None), "");
    }

    #[test]
    fn query_terms_drop_stopwords_and_short_words() {
        assert_eq!(extract_query_terms("Where does the API load env_config? load it"), vec!["api", "load", "env_config"]);
    }

    #[test]
    fn header_counts_files_and_top() {
        let r = vec![json!({"metadata": {"path": "/a"}}), json!({"metadata": {"path": "/a"}})];
        assert_eq!(result_count_header(&r, 5.0), "Found 2 matches (showing 2) across 1 file");
        assert_eq!(result_count_header(&r[..1], 1.0), "Found 1 match (showing top 1) across 1 file");
        assert_eq!(result_count_header(&r, f64::NAN), "Found 2 matches (showing top 2) across 1 file");
    }

    #[test]
    fn snippet_lines_drop_noise_and_cut_long_lines() {
        let long = "x".repeat(150);
        let out = clean_snippet_lines(&format!("File: a.ts\n// a.ts File: x\n  code  \n\n---\n{long}"));
        assert_eq!(out, vec!["// a.ts".to_string(), "  code".to_string(), format!("{}{DIM_ELLIPSIS}", "x".repeat(140))]);
    }

    #[test]
    fn signature_line_skips_punctuation_and_comments() {
        assert_eq!(first_signature_line(&["// note", "  })", "{", "export function add(a, b) {"]), Some(3));
        assert_eq!(first_signature_line(&["abc", "- item"]), None);
    }

    #[test]
    fn prefix_cuts_in_utf16_units() {
        assert_eq!(js_prefix("a😀b", 2), "a\u{FFFD}");
        assert_eq!(js_len("a😀b"), 4);
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn relative_on_windows() {
        crate::paths::as_windows(|| assert_eq!(rel_if_absolute(r"C:\p", r"C:\p\src\a.ts"), r"src\a.ts"));
    }
}
