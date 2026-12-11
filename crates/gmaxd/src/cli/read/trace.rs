//! `src/commands/trace.ts`: the callers and callees of a symbol, or with
//! `--inbound` only its callers and the lines that call it.

use super::peek::kind_tag;
use super::callsites::{FileCache, find_call_site_snippet};
use super::common::*;
use super::trace_evidence::{Coverage, Observation, evidence_note, evidence_summary};
use crate::cli::footer::truthy;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match trace(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Trace failed:", &f),
    }
}

/// `Math.min(Math.max(v, lo), hi)`, which keeps a NaN.
fn js_clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v.is_nan() { v } else { v.max(lo).min(hi) }
}

/// A number as `JSON.stringify` sends it: NaN is `null`.
fn json_num(v: f64) -> Value {
    if v.is_nan() {
        Value::Null
    } else if v.fract() == 0.0 && v.abs() < 9e15 {
        json!(v as i64)
    } else {
        json!(v)
    }
}

fn str_of(v: &Value, key: &str) -> String {
    s(v.get(key))
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn edge_kind(node: &Value) -> Option<String> {
    node.get("edgeKind").and_then(Value::as_str).map(String::from)
}

fn trace(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let symbol = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let st = Style::stdout();
    let depth_arg = opt_str(inv, "depth").filter(|d| !d.is_empty()).unwrap_or("1");
    let parsed_depth = parse_int(depth_arg);
    let requested = if parsed_depth.is_finite() && parsed_depth > 0.0 { json_num(parsed_depth) } else { Value::Null };
    let depth = js_clamp(parsed_depth, 1.0, 3.0);
    let limit_arg = opt_str(inv, "limit").filter(|d| !d.is_empty()).unwrap_or("10");
    let inbound_limit = js_clamp(parse_int(limit_arg), 1.0, 30.0);

    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    payload.insert("hops".into(), json_num(depth));
    payload.insert("requestedDepth".into(), requested);
    let resp = call_graph_verb(&project_root, &scope, "graph.trace", payload)?;
    let graph = resp.get("graph").cloned().unwrap_or(Value::Null);
    let mut coverage = Coverage::normalize(&graph, if depth.is_finite() { depth } else { 1.0 });
    let center = graph.get("center").filter(|c| truthy(Some(c)));

    if flag(inv, "inbound") {
        let Some(center) = center else {
            let mut lines = symbol_not_found_lines(&symbol, agent, st);
            lines.push(if agent { evidence_summary(&coverage) } else { evidence_note(&coverage) });
            log(&lines.join("\n"));
            return Ok(1);
        };
        let mut cache = FileCache::new();
        let with_snippets = inv.opts.get("snippets") != Some(&Value::Bool(false));
        let tree =
            build_inbound_tree(items(&graph, "callerTree"), &symbol, &mut cache, with_snippets, inbound_limit, &mut coverage);
        let callees = items(&graph, "callees").len() as f64;
        coverage.display("display_callees", callees, 0.0, None, callees);
        let importers = items(&graph, "importers").len() as f64;
        coverage.display("display_importers", importers, 0.0, None, importers);
        if agent {
            log(&format!(
                "{}\n{}",
                format_inbound_agent(center, &tree, &project_root, with_snippets),
                evidence_summary(&coverage)
            ));
        } else {
            log(&format!(
                "{}\n{}",
                format_inbound_human(center, &tree, &project_root, with_snippets, st),
                evidence_note(&coverage)
            ));
        }
        return Ok(0);
    }
    if agent {
        log(&format_trace_agent(&graph, coverage, &project_root, flag(inv, "raw")));
    } else {
        log(&format_trace(&graph, coverage, &symbol, st));
    }
    Ok(if center.is_some() { 0 } else { 1 })
}

/// `formatTraceAgent(graph, projectRoot, raw)`.
fn format_trace_agent(graph: &Value, mut coverage: Coverage, root: &str, raw: bool) -> String {
    let Some(center) = graph.get("center").filter(|c| truthy(Some(c))) else {
        return format!("(not found)\n{}", evidence_summary(&coverage));
    };
    fn count_rows(tree: &[Value]) -> usize {
        tree.iter().map(|t| 1 + count_rows(items(t, "callers"))).sum()
    }
    let caller_rows = count_rows(items(graph, "callerTree"));
    let mut lines = vec![format!(
        "{}\t{}:{}\t{}",
        str_of(center, "symbol"),
        rel(&str_of(center, "file"), root),
        str_of(center, "line"),
        str_of(center, "role")
    )];
    let walker = AgentWalk { center, root, raw };
    let mut displayed = 0;
    let top: Vec<&Value> = items(graph, "callerTree").iter().collect();
    walker.walk(&top, 0, &mut lines, &mut displayed);
    let callees = items(graph, "callees");
    for c in callees {
        if truthy(c.get("file")) {
            lines.push(format!("-> {}\t{}:{}", str_of(c, "symbol"), rel(&str_of(c, "file"), root), str_of(c, "line")));
        } else {
            let why = if c.get("resolution").and_then(Value::as_str) == Some("ambiguous-member") {
                "receiver unresolved"
            } else {
                "not indexed"
            };
            lines.push(format!("-> {}\t({why})", str_of(c, "symbol")));
        }
    }
    let (rows, shown) = (caller_rows as f64, displayed as f64);
    coverage.display("display_callers", rows, shown, None, rows - shown);
    coverage.display("display_callees", callees.len() as f64, callees.len() as f64, None, 0.0);
    let importers = items(graph, "importers").len() as f64;
    coverage.display("display_importers", importers, 0.0, None, importers);
    lines.push(evidence_summary(&coverage));
    lines.join("\n")
}

struct AgentWalk<'a> {
    center: &'a Value,
    root: &'a str,
    raw: bool,
}

struct Group<'a> {
    symbol: String,
    file: &'a Value,
    lines: Vec<f64>,
    sub: Vec<&'a Value>,
    edge_kind: Option<String>,
}

impl<'a> AgentWalk<'a> {
    /// A self edge is the traced symbol naming itself, or its own definition
    /// chunk surfacing as a caller.
    fn is_self_edge(&self, n: &Value) -> bool {
        n.get("symbol") == self.center.get("symbol")
            || (n.get("file") == self.center.get("file") && n.get("line") == self.center.get("line"))
    }

    /// `walkCallers(tree, depth)`: unless raw, callers repeated by symbol and
    /// file collapse onto one row with their lines merged.
    fn walk(&self, tree: &[&'a Value], depth: usize, lines: &mut Vec<String>, displayed: &mut usize) {
        let pad = "  ".repeat(depth);
        if self.raw {
            for t in tree {
                let node = t.get("node").unwrap_or(&Value::Null);
                *displayed += 1;
                lines.push(format!(
                    "{pad}<- {}\t{}:{}{}",
                    str_of(node, "symbol"),
                    rel(&str_of(node, "file"), self.root),
                    str_of(node, "line"),
                    kind_tag(edge_kind(node).as_deref())
                ));
                let sub: Vec<&Value> = items(t, "callers").iter().collect();
                self.walk(&sub, depth + 1, lines, displayed);
            }
            return;
        }
        let mut groups: IndexMap<String, Group<'a>> = IndexMap::new();
        for t in tree {
            let node = t.get("node").unwrap_or(&Value::Null);
            if self.is_self_edge(node) {
                continue;
            }
            let key = format!("{}\t{}", str_of(node, "symbol"), str_of(node, "file"));
            let g = groups.entry(key).or_insert_with(|| Group {
                symbol: str_of(node, "symbol"),
                file: node.get("file").unwrap_or(&Value::Null),
                lines: Vec::new(),
                sub: Vec::new(),
                edge_kind: edge_kind(node),
            });
            let line = num(node.get("line"));
            if !g.lines.iter().any(|l| *l == line || (l.is_nan() && line.is_nan())) {
                g.lines.push(line);
            }
            g.sub.extend(items(t, "callers"));
        }
        for g in groups.values() {
            *displayed += 1;
            let mut sorted = g.lines.clone();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let locs: Vec<String> = sorted.iter().map(|l| js_number(*l)).collect();
            let loc = if truthy(Some(g.file)) {
                format!("{}:{}", rel(&s(Some(g.file)), self.root), locs.join(","))
            } else {
                "(not indexed)".into()
            };
            lines.push(format!("{pad}<- {}\t{loc}{}", g.symbol, kind_tag(g.edge_kind.as_deref())));
            self.walk(&g.sub, depth + 1, lines, displayed);
        }
    }
}

/// `InboundCaller`.
struct Inbound {
    symbol: String,
    file: Value,
    line: f64,
    snippet: Option<String>,
    snippet_line: Option<usize>,
    edge_kind: Option<String>,
    callers: Vec<Inbound>,
}

impl Inbound {
    fn loc(&self, root: &str) -> String {
        if truthy(Some(&self.file)) {
            let line = self.snippet_line.map_or(self.line, |l| l as f64);
            format!("{}:{}", rel(&s(Some(&self.file)), root), js_number(line + 1.0))
        } else {
            "(not indexed)".into()
        }
    }
}

/// `buildInboundTree(callerTree, targetSymbol, fileCache, withSnippets,
/// limit, display)`: rows re-anchored to the calling line and deduplicated
/// by it, at most `limit` per node.
fn build_inbound_tree(
    tree: &[Value],
    target: &str,
    cache: &mut FileCache,
    with_snippets: bool,
    limit: f64,
    coverage: &mut Coverage,
) -> Vec<Inbound> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut processed = 0usize;
    let mut stopped_early = false;
    for t in tree {
        processed += 1;
        let node = t.get("node").unwrap_or(&Value::Null);
        let file = str_of(node, "file");
        let line = num(node.get("line"));
        let snippet = if with_snippets { find_call_site_snippet(cache, &file, line, target) } else { None };
        let anchor = snippet.as_ref().map_or_else(|| str_of(node, "line"), |(_, l)| l.to_string());
        if !seen.insert(format!("{file}:{anchor}")) {
            continue;
        }
        let symbol = str_of(node, "symbol");
        let callers = build_inbound_tree(items(t, "callers"), &symbol, cache, with_snippets, limit, coverage);
        out.push(Inbound {
            symbol,
            file: node.get("file").cloned().unwrap_or(Value::Null),
            line,
            snippet_line: snippet.as_ref().map(|(_, l)| *l),
            snippet: snippet.map(|(s, _)| s),
            edge_kind: edge_kind(node),
            callers,
        });
        if out.len() as f64 >= limit {
            stopped_early = processed < tree.len();
            break;
        }
    }
    let (processed, retained, filtered) = (processed as f64, out.len() as f64, (processed - seen.len()) as f64);
    if stopped_early {
        // Unread siblings may dedupe to the displayed prefix, so the cap
        // cannot establish an exact omitted count.
        coverage.add(
            "display_callers",
            Observation {
                observed: processed,
                retained,
                filtered_by_policy: filtered,
                limit: Some(limit),
                limited: true,
                status: Some("unknown"),
                reasons: vec!["display_limit_dedupe_unknown".into()],
                omitted_exact: None,
                omitted_lower_bound: 0.0,
            },
        );
    } else {
        coverage.display("display_callers", processed, retained, Some(limit), filtered);
    }
    out
}

fn center_line(center: &Value, root: &str) -> String {
    format!("{}:{}", rel(&str_of(center, "file"), root), js_number(num(center.get("line")) + 1.0))
}

/// `formatInboundAgent(center, tree, projectRoot, withSnippets)`.
fn format_inbound_agent(center: &Value, tree: &[Inbound], root: &str, with_snippets: bool) -> String {
    fn walk(nodes: &[Inbound], depth: usize, root: &str, with_snippets: bool, lines: &mut Vec<String>) {
        for n in nodes {
            let tag = kind_tag(n.edge_kind.as_deref());
            let mut row = format!("{}{}\t{}{tag}", "  ".repeat(depth), n.loc(root), n.symbol);
            if with_snippets {
                row.push('\t');
                row.push_str(n.snippet.as_deref().unwrap_or(""));
            }
            lines.push(row);
            walk(&n.callers, depth + 1, root, with_snippets, lines);
        }
    }
    let mut lines =
        vec![format!("{}\t{}\t{}", str_of(center, "symbol"), center_line(center, root), str_of(center, "role"))];
    walk(tree, 0, root, with_snippets, &mut lines);
    lines.join("\n")
}

/// `formatInboundHuman(center, tree, projectRoot, withSnippets)`.
fn format_inbound_human(center: &Value, tree: &[Inbound], root: &str, with_snippets: bool, st: Style) -> String {
    fn count(nodes: &[Inbound]) -> usize {
        nodes.iter().map(|n| 1 + count(&n.callers)).sum()
    }
    let mut lines = vec![
        format!(
            "{} {}",
            st.bold(&format!("inbound callers of {}", str_of(center, "symbol"))),
            st.dim(&format!("({})", count(tree)))
        ),
        format!("  {}", st.dim(&format!("{}  [{}]", center_line(center, root), str_of(center, "role")))),
    ];
    if tree.is_empty() {
        lines.push(st.dim("  (none in scope)"));
        return lines.join("\n");
    }
    fn walk(nodes: &[Inbound], depth: usize, root: &str, with_snippets: bool, st: Style, lines: &mut Vec<String>) {
        for n in nodes {
            let indent = "  ".repeat(depth + 1);
            lines.push(format!(
                "{indent}{}  {}{}",
                n.symbol,
                st.dim(&n.loc(root)),
                st.dim(&kind_tag(n.edge_kind.as_deref()))
            ));
            if let Some(snippet) = n.snippet.as_deref().filter(|s| with_snippets && !s.is_empty()) {
                lines.push(format!("{indent}  {}", st.dim(snippet)));
            }
            walk(&n.callers, depth + 1, root, with_snippets, st, lines);
        }
    }
    walk(tree, 0, root, with_snippets, st, &mut lines);
    lines.join("\n")
}

/// `formatTrace(graph, {symbol})` from `formatter.ts`.
fn format_trace(graph: &Value, mut coverage: Coverage, symbol: &str, st: Style) -> String {
    let Some(center) = graph.get("center").filter(|c| truthy(Some(c))) else {
        let mut lines = symbol_not_found_lines(symbol, false, st);
        lines.push(st.dim(&evidence_note(&coverage)));
        return lines.join("\n");
    };
    let mut lines: Vec<String> = Vec::new();
    let all_importers = items(graph, "importers");
    let importers: Vec<&Value> = all_importers.iter().filter(|p| Some(*p) != center.get("file")).collect();
    let total = all_importers.len() as f64;
    let kept = importers.len() as f64;
    coverage.display("display_importers", total, kept.min(10.0), Some(10.0), total - kept);
    if !importers.is_empty() {
        lines.push(st.bold("Imported by:"));
        for imp in importers.iter().take(10) {
            lines.push(format!("  {}", st.dim(&s(Some(imp)))));
        }
        lines.push(String::new());
    }

    fn render(trees: &[Value], depth: usize, st: Style, lines: &mut Vec<String>, rows: &mut usize) {
        for t in trees {
            *rows += 1;
            let node = t.get("node").unwrap_or(&Value::Null);
            lines.push(format!(
                "{}{} {} {}",
                "  ".repeat(depth),
                st.blue("↑"),
                st.green(&str_of(node, "symbol")),
                st.dim(&format!("({}:{})", str_of(node, "file"), str_of(node, "line")))
            ));
            render(items(t, "callers"), depth + 1, st, lines, rows);
        }
    }
    let mut caller_rows = 0usize;
    let tree = items(graph, "callerTree");
    if !tree.is_empty() {
        lines.push(st.bold("Callers (Who calls this?):"));
        render(tree, 1, st, &mut lines, &mut caller_rows);
    } else {
        lines.push(st.dim("No known callers."));
    }
    lines.push(String::new());

    lines.push(st.bold(&format!("▶ {}", str_of(center, "symbol"))));
    lines.push(format!("  {}", st.dim(&format!("Defined in {}:{}", str_of(center, "file"), str_of(center, "line")))));
    lines.push(format!("  {}", st.dim(&format!("Role: {}", str_of(center, "role")))));
    lines.push(String::new());

    let callees = items(graph, "callees");
    if !callees.is_empty() {
        lines.push(st.bold("Callees (What does this call?):"));
        for c in callees {
            if truthy(c.get("file")) {
                lines.push(format!(
                    "  {} {} {}",
                    st.cyan("↓"),
                    st.green(&str_of(c, "symbol")),
                    st.dim(&format!("({}:{})", str_of(c, "file"), str_of(c, "line")))
                ));
            } else {
                let why = if c.get("resolution").and_then(Value::as_str) == Some("ambiguous-member") {
                    "(receiver unresolved)"
                } else {
                    "(not indexed)"
                };
                lines.push(format!("  {} {} {}", st.cyan("↓"), str_of(c, "symbol"), st.dim(why)));
            }
        }
    } else {
        lines.push(st.dim("No known callees."));
    }
    let rows = caller_rows as f64;
    coverage.display("display_callers", rows, rows, None, 0.0);
    coverage.display("display_callees", callees.len() as f64, callees.len() as f64, None, 0.0);
    lines.push(st.dim(&evidence_note(&coverage)));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(symbol: &str, file: &str, line: i64, kind: Option<&str>, callers: Vec<Value>) -> Value {
        let mut n = json!({"symbol": symbol, "file": file, "line": line});
        if let Some(k) = kind {
            n["edgeKind"] = json!(k);
        }
        json!({"node": n, "callers": callers})
    }

    fn graph() -> Value {
        json!({
            "center": {"symbol": "add", "file": "/r/src/math.ts", "line": 3, "role": "DEFINITION"},
            "callerTree": [
                node("run", "/r/src/a.ts", 9, Some("member"), vec![node("main", "/r/src/m.ts", 1, None, vec![])]),
                node("run", "/r/src/a.ts", 4, None, vec![node("boot", "/r/src/b.ts", 2, None, vec![])]),
                node("add", "/r/src/math.ts", 7, None, vec![node("hidden", "/r/x.ts", 1, None, vec![])]),
            ],
            "callees": [{"symbol": "x.y", "resolution": "ambiguous-member"}, {"symbol": "z"}],
            "importers": ["/r/src/math.ts", "/r/src/c.ts"],
        })
    }

    #[test]
    fn agent_rows_collapse_repeats_and_hide_self_edges() {
        let g = graph();
        let out = format_trace_agent(&g, Coverage::normalize(&g, 1.0), "/r", false);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            &lines[..6],
            &[
                "add\tsrc/math.ts:3\tDEFINITION",
                "<- run\tsrc/a.ts:4,9 (member)",
                "  <- main\tsrc/m.ts:1",
                "  <- boot\tsrc/b.ts:2",
                "-> x.y\t(receiver unresolved)",
                "-> z\t(not indexed)",
            ]
        );
        let raw = format_trace_agent(&g, Coverage::normalize(&g, 1.0), "/r", true);
        assert!(raw.contains("\n<- add\tsrc/math.ts:7\n  <- hidden\tx.ts:1\n"));
    }

    #[test]
    fn human_forms_keep_colors_around_empty_tags() {
        let st = Style { on: true };
        let tree = vec![Inbound {
            symbol: "run".into(),
            file: json!("/r/src/a.ts"),
            line: 3.0,
            snippet: Some("add(1)".into()),
            snippet_line: Some(5),
            edge_kind: None,
            callers: vec![],
        }];
        let center = graph()["center"].clone();
        let out = format_inbound_human(&center, &tree, "/r", true, st);
        assert_eq!(
            out,
            "\x1b[1minbound callers of add\x1b[22m \x1b[2m(1)\x1b[22m\n  \x1b[2msrc/math.ts:4  [DEFINITION]\x1b[22m\n  run  \x1b[2msrc/a.ts:6\x1b[22m\x1b[2m\x1b[22m\n    \x1b[2madd(1)\x1b[22m"
        );
        assert_eq!(format_inbound_agent(&center, &tree, "/r", false), "add\tsrc/math.ts:4\tDEFINITION\nsrc/a.ts:6\trun");
    }

    #[test]
    fn the_human_trace_styles_each_part() {
        let st = Style { on: true };
        let g = graph();
        let out = format_trace(&g, Coverage::normalize(&g, 1.0), "add", st);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            &lines[..6],
            &[
                "\x1b[1mImported by:\x1b[22m",
                "  \x1b[2m/r/src/c.ts\x1b[22m",
                "",
                "\x1b[1mCallers (Who calls this?):\x1b[22m",
                "  \x1b[34m↑\x1b[39m \x1b[32mrun\x1b[39m \x1b[2m(/r/src/a.ts:9)\x1b[22m",
                "    \x1b[34m↑\x1b[39m \x1b[32mmain\x1b[39m \x1b[2m(/r/src/m.ts:1)\x1b[22m",
            ]
        );
        assert!(out.contains("\n  \x1b[36m↓\x1b[39m x.y \x1b[2m(receiver unresolved)\x1b[22m\n"));
        assert!(lines.last().unwrap().starts_with("\x1b[2mIndexed references"));
        let missing = json!({"center": null});
        let out = format_trace(&missing, Coverage::normalize(&missing, 1.0), "nope", st);
        assert!(out.starts_with("Symbol not found: \x1b[1mnope\x1b[22m\n\n\x1b[2mPossible reasons:\x1b[22m"));
        assert!(out.ends_with("(legacy producer)..\x1b[22m"));
    }

    #[test]
    fn nan_options_stay_nan() {
        assert!(js_clamp(f64::NAN, 1.0, 30.0).is_nan());
        assert_eq!(js_clamp(0.0, 1.0, 3.0), 1.0);
        assert_eq!(json_num(f64::NAN), Value::Null);
        assert_eq!(json_num(3.0), json!(3));
    }
}
