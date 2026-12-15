//! `src/commands/peek.ts`: signature, callers and callees of a symbol.

use super::callsites::{FileCache, resolve_call_sites};
use super::common::*;
use crate::cli::footer::truthy;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

const MAX_CALLERS: usize = 5;
const MAX_CALLEES: usize = 8;

pub struct Signature {
    pub signature: String,
    pub signature_only: String,
}

/// `extractSignature(projectRoot, filePath, startLine, endLine)`.
pub fn extract_signature(project_root: &str, file: &str, start: f64, end: f64) -> Signature {
    let unavailable = || Signature { signature: "(source not available)".into(), signature_only: "(source not available)".into() };
    let Some(content) = resolve_contained_file(project_root, file).and_then(|p| read_utf8(&p)) else { return unavailable() };
    let lines: Vec<&str> = content.split('\n').collect();
    let chunk = js_slice(&lines, start, end + 1.0);
    let body_lines = chunk.len();
    let mut sig: Vec<&str> = Vec::new();
    let mut depth: i64 = 0;
    for line in &chunk {
        sig.push(line);
        for ch in line.chars() {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
        }
        if depth <= 0 && (line.contains('{') || line.contains("=>")) {
            break;
        }
        if sig.len() >= 12 {
            break;
        }
    }
    if sig.len() >= body_lines {
        let whole = chunk.join("\n");
        return Signature { signature: whole.clone(), signature_only: whole };
    }
    let joined = sig.join("\n");
    Signature {
        signature: format!("{joined}\n    // ... ({} lines)\n  }}", body_lines - sig.len()),
        signature_only: joined,
    }
}

/// `array.slice(start, end)` with JavaScript's index rules.
pub fn js_slice<'a, T: Copy>(items: &[T], start: f64, end: f64) -> Vec<T> {
    let len = items.len() as f64;
    let at = |v: f64| {
        let v = if v.is_nan() { 0.0 } else { v.trunc() };
        if v < 0.0 { (len + v).max(0.0) } else { v.min(len) }
    };
    let (a, b) = (at(start) as usize, at(end) as usize);
    if a >= b { vec![] } else { items[a..b].to_vec() }
}

struct Caller {
    symbol: String,
    file: String,
    line: f64,
    edge_kind: Option<String>,
}

fn caller_of(node: &Value) -> Caller {
    Caller {
        symbol: s(node.get("symbol")),
        file: s(node.get("file")),
        line: num(node.get("line")),
        edge_kind: node.get("edgeKind").and_then(Value::as_str).map(String::from),
    }
}

pub(super) fn kind_tag(k: Option<&str>) -> String {
    match k {
        Some(k @ ("member" | "type")) => format!(" ({k})"),
        _ => String::new(),
    }
}

/// `hopLabelAgent(hops, evidence)`.
pub fn hop_label_agent(hops: f64, evidence: bool) -> String {
    if evidence {
        "file-candidate".into()
    } else if hops == -1.0 {
        "via-import".into()
    } else if hops == 0.0 {
        "direct".into()
    } else {
        format!("{}-hop", js_number(hops))
    }
}

fn footer_rel(p: &str, root: &str) -> String {
    match p.strip_prefix(&crate::walk::node_path::with_sep(root)) {
        Some(rest) => rest.to_string(),
        None => p.to_string(),
    }
}

/// `renderTestsFooterAgent(tests, projectRoot)`.
pub fn tests_footer_agent(tests: &[Value], root: &str) -> Vec<String> {
    let mut lines: Vec<String> = tests
        .iter()
        .take(5)
        .map(|t| {
            format!(
                "t: {}:{}\t{}\t{}",
                footer_rel(&s(t.get("file")), root),
                line1(t.get("line")),
                s(t.get("symbol")),
                hop_label_agent(num(t.get("hops")), truthy(t.get("evidence")))
            )
        })
        .collect();
    if tests.len() > 5 {
        lines.push(format!("t: ... {} more", tests.len() - 5));
    }
    lines
}

/// `renderTestsFooterHuman(tests, projectRoot)`.
pub fn tests_footer_human(tests: &[Value], root: &str, st: Style) -> Vec<String> {
    let mut lines = vec![String::new(), format!("tests ({}):", tests.len())];
    for t in tests.iter().take(5) {
        let hops = num(t.get("hops"));
        let label = if truthy(t.get("evidence")) {
            "same-file candidate".to_string()
        } else if hops == -1.0 {
            "via import".to_string()
        } else {
            hop_label_agent(hops, false)
        };
        lines.push(format!(
            "  {} {} {}",
            pad_end(&s(t.get("symbol")), 25),
            st.dim(&format!("{}:{}", footer_rel(&s(t.get("file")), root), line1(t.get("line")))),
            st.dim(&format!("({label})"))
        ));
    }
    if tests.len() > 5 {
        lines.push(st.dim(&format!("  ... and {} more", tests.len() - 5)));
    }
    lines
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match peek(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Peek failed:", &f),
    }
}

fn peek(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let symbol = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let tests_on = inv.opts.get("tests") != Some(&Value::Bool(false));
    let depth_arg = opt_str(inv, "depth").filter(|d| !d.is_empty()).unwrap_or("1");
    let depth = parse_int(depth_arg).max(1.0).min(3.0);
    let depth = if parse_int(depth_arg).is_nan() { f64::NAN } else { depth };
    let st = Style::stdout();

    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    payload.insert("depth".into(), if depth.is_nan() { Value::Null } else { json!(depth as i64) });
    payload.insert("includeTests".into(), json!(tests_on));
    let resp = call_graph_verb(&project_root, &scope, "graph.peek", payload)?;
    let store = resp.get("peek").cloned().unwrap_or(Value::Null);

    let chunks: Vec<(String, f64)> = store
        .get("defChunks")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|c| (s(c.get("path")), num(c.get("startLine")))).collect())
        .unwrap_or_default();
    let mut distinct: IndexMap<String, f64> = IndexMap::new();
    for (p, l) in &chunks {
        distinct.entry(p.clone()).or_insert(*l);
    }
    let mut by_lang: IndexMap<String, Vec<&(String, f64)>> = IndexMap::new();
    for c in &chunks {
        by_lang.entry(language_of(&c.0)).or_default().push(c);
    }
    if by_lang.len() >= 2 {
        let mut lines = vec![format!("Symbol '{symbol}' is defined in multiple languages:")];
        for (lang, group) in &by_lang {
            let c = group[0];
            lines.push(format!("  {} {}:{}", pad_end(lang, 6), rel(&c.0, &project_root), js_number(c.1 + 1.0)));
        }
        lines.push(format!("Disambiguate with --root or pin to a path: gmax peek {symbol} --root <project-root>"));
        log(&lines.join("\n"));
        return Ok(1);
    }

    let graph = store.get("graph").cloned().unwrap_or(Value::Null);
    let Some(center) = graph.get("center").filter(|c| truthy(Some(c))) else {
        log(&symbol_not_found_lines(&symbol, agent, st).join("\n"));
        return Ok(1);
    };
    let center_file = s(center.get("file"));
    let meta = store.get("meta").filter(|m| truthy(Some(m)));
    let exported = meta.and_then(|m| m.get("isExported")) == Some(&Value::Bool(true));
    let (start, end) = match meta {
        Some(m) => (num(m.get("startLine")), num(m.get("endLine"))),
        None => (num(center.get("line")), num(center.get("line"))),
    };

    let caller_tree = store.get("callerTree").filter(|t| truthy(Some(t)));
    let caller_list: Vec<Caller> = match caller_tree {
        Some(tree) if depth > 1.0 => {
            fn walk(tree: &Value, out: &mut Vec<Caller>) {
                for t in tree.as_array().into_iter().flatten() {
                    out.push(caller_of(t.get("node").unwrap_or(&Value::Null)));
                    walk(t.get("callers").unwrap_or(&Value::Null), out);
                }
            }
            let mut flat = Vec::new();
            walk(tree, &mut flat);
            flat
        }
        _ => graph.get("callers").and_then(Value::as_array).into_iter().flatten().map(caller_of).collect(),
    };
    let mut kind_by_sym: HashMap<String, Option<String>> = HashMap::new();
    for c in &caller_list {
        kind_by_sym.entry(c.symbol.clone()).or_insert_with(|| c.edge_kind.clone());
    }
    let readable: Vec<(String, String, f64)> = caller_list
        .iter()
        .filter_map(|c| resolve_contained_file(&project_root, &c.file).map(|f| (c.symbol.clone(), f, c.line)))
        .collect();
    let mut cache = FileCache::new();
    let callers: Vec<Caller> = resolve_call_sites(&readable, &symbol, &mut cache)
        .into_iter()
        .map(|c| Caller {
            edge_kind: kind_by_sym.get(&c.symbol).cloned().flatten(),
            line: c.snippet_line.map_or(c.line, |l| l as f64),
            symbol: c.symbol,
            file: c.file,
        })
        .collect();

    let mut seen = HashSet::new();
    let callees: Vec<(String, String, Option<&Value>)> = graph
        .get("callees")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| {
            truthy(c.get("file")) || truthy(c.get("resolution")) || !crate::verbs::builtins::is_builtin_callee(&s(c.get("symbol")))
        })
        .filter(|c| seen.insert(s(c.get("symbol"))))
        .map(|c| {
            let sym = s(c.get("symbol"));
            let shown = if truthy(c.get("resolution")) { format!("{sym} (receiver unresolved)") } else { sym };
            (shown, if truthy(c.get("file")) { s(c.get("file")) } else { String::new() }, c.get("line"))
        })
        .collect();

    let others: Vec<String> = if distinct.len() > 1 {
        distinct
            .iter()
            .filter(|(p, _)| **p != center_file)
            .take(4)
            .map(|(p, l)| format!("{}:{}", rel(p, &project_root), js_number(l + 1.0)))
            .collect()
    } else {
        vec![]
    };
    let footer_tests: Option<Vec<Value>> = store.get("footerTests").and_then(Value::as_array).cloned().filter(|t| !t.is_empty());
    let loc = |file: &str, line: Option<&Value>| format!("{}:{}", rel(file, &project_root), line1(line));
    let caller_loc = |c: &Caller| format!("{}:{}", rel(&c.file, &project_root), js_number(c.line + 1.0));

    if agent {
        log(&format!(
            "{}\t{}\t{}\t{}",
            s(center.get("symbol")),
            loc(&center_file, center.get("line")),
            s(center.get("role")),
            if exported { "exported" } else { "" }
        ));
        if !others.is_empty() {
            log(&format!("also-defined: {} — showing the first; pin with --in <subpath>", others.join(", ")));
        }
        let sig = extract_signature(&project_root, &center_file, start, end);
        let one_line = sig.signature_only.split('\n').map(trim).collect::<Vec<_>>().join(" ");
        log(&format!("sig: {}", collapse_spaces(&one_line)));
        for c in callers.iter().take(MAX_CALLERS) {
            let at = if c.file.is_empty() { "(not indexed)".into() } else { caller_loc(c) };
            log(&format!("<- {}\t{at}{}", c.symbol, kind_tag(c.edge_kind.as_deref())));
        }
        if callers.len() > MAX_CALLERS {
            log(&format!("<- ... {} more", callers.len() - MAX_CALLERS));
        }
        for (sym, file, line) in callees.iter().take(MAX_CALLEES) {
            let at = if file.is_empty() { "(not indexed)".into() } else { loc(file, *line) };
            log(&format!("-> {sym}\t{at}"));
        }
        if callees.len() > MAX_CALLEES {
            log(&format!("-> ... {} more", callees.len() - MAX_CALLEES));
        }
        if tests_on && let Some(tests) = &footer_tests {
            for line in tests_footer_agent(tests, &project_root) {
                log(&line);
            }
        }
    } else {
        let exported_str = if exported { ", exported" } else { "" };
        log(&format!(
            "{}  {}  {}",
            st.bold(&format!("peek: {}", s(center.get("symbol")))),
            st.dim(&loc(&center_file, center.get("line"))),
            st.dim(&format!("[{}{exported_str}]", s(center.get("role"))))
        ));
        if !others.is_empty() {
            log(&st.dim(&format!("  also defined in: {} — showing the first; pin with --in <subpath>", others.join(", "))));
        }
        log("");
        let sig = extract_signature(&project_root, &center_file, start, end);
        for line in sig.signature.split('\n') {
            log(&format!("  {line}"));
        }
        log("");
        if callers.is_empty() {
            log(&st.dim("No known callers."));
        } else {
            log(&st.bold(&format!("callers ({}):", callers.len())));
            for c in callers.iter().take(MAX_CALLERS) {
                let tag = st.dim(&kind_tag(c.edge_kind.as_deref()));
                if c.file.is_empty() {
                    log(&format!("  {} {} {}{tag}", st.blue("\u{2190}"), pad_end(&c.symbol, 25), st.dim("(not indexed)")));
                } else {
                    log(&format!("  {} {} {}{tag}", st.blue("\u{2190}"), st.green(&pad_end(&c.symbol, 25)), st.dim(&caller_loc(c))));
                }
            }
            if callers.len() > MAX_CALLERS {
                log(&st.dim(&format!("  ... and {} more", callers.len() - MAX_CALLERS)));
            }
        }
        log("");
        if callees.is_empty() {
            log(&st.dim("No known callees."));
        } else {
            log(&st.bold(&format!("callees ({}):", callees.len())));
            for (sym, file, line) in callees.iter().take(MAX_CALLEES) {
                if file.is_empty() {
                    log(&format!("  {} {} {}", st.cyan("\u{2192}"), pad_end(sym, 25), st.dim("(not indexed)")));
                } else {
                    log(&format!("  {} {} {}", st.cyan("\u{2192}"), st.green(&pad_end(sym, 25)), st.dim(&loc(file, *line))));
                }
            }
            if callees.len() > MAX_CALLEES {
                log(&st.dim(&format!("  ... and {} more", callees.len() - MAX_CALLEES)));
            }
        }
        if tests_on && let Some(tests) = &footer_tests {
            for line in tests_footer_human(tests, &project_root, st) {
                log(&line);
            }
        }
    }
    if depth > 1.0 {
        log(&format!("{}Caller {}", if agent { "# " } else { "" }, graph_work_note(store.get("callerWork"))));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_follow_javascript() {
        let v = [1, 2, 3, 4];
        assert_eq!(js_slice(&v, 1.0, 3.0), vec![2, 3]);
        assert_eq!(js_slice(&v, 3.0, 10.0), vec![4]);
        assert_eq!(js_slice(&v, 5.0, 10.0), Vec::<i32>::new());
        assert_eq!(js_slice(&v, -2.0, 10.0), vec![3, 4]);
    }

    #[test]
    fn hop_labels() {
        assert_eq!(hop_label_agent(-1.0, false), "via-import");
        assert_eq!(hop_label_agent(0.0, false), "direct");
        assert_eq!(hop_label_agent(2.0, false), "2-hop");
        assert_eq!(hop_label_agent(2.0, true), "file-candidate");
    }

    #[test]
    fn spaces_collapse_as_javascript_does() {
        assert_eq!(collapse_spaces("a \t b\u{a0}\u{a0}c"), "a b c");
        assert_eq!(trim("\u{feff} x \u{85}"), "x \u{85}");
    }
}
