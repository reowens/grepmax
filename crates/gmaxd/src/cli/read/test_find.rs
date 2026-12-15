//! `src/commands/test-find.ts` (`gmax test`): the test files that exercise a
//! symbol or a file's symbols, one line per file, with the grouping and
//! labels of `src/lib/graph/test-hits.ts`.

use super::common::*;
use super::peek::hop_label_agent;
use crate::cli::footer::truthy;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use crate::verbs::locale_compare;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match test_find(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Test find failed:", &f),
    }
}

/// `TestFileHit`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TestFile {
    pub file: String,
    pub line: f64,
    pub hops: f64,
    pub evidence: bool,
    pub via: Vec<String>,
}

fn hop_rank(hops: f64) -> f64 {
    if hops == -1.0 { 9007199254740991.0 } else { hops }
}

fn by_evidence_then_hops(a: (bool, f64), b: (bool, f64)) -> Ordering {
    a.0.cmp(&b.0).then_with(|| hop_rank(a.1).partial_cmp(&hop_rank(b.1)).unwrap_or(Ordering::Equal))
}

/// `groupTestHitsByFile(hits)`: one row per test file, its best hit's line
/// and hops, and the caller symbols in it as `via`.
pub(super) fn group_test_hits_by_file(hits: &[Value]) -> Vec<TestFile> {
    let mut ordered: Vec<&Value> = hits.iter().collect();
    let key = |h: &Value| (truthy(h.get("evidence")), num(h.get("hops")));
    ordered.sort_by(|a, b| by_evidence_then_hops(key(a), key(b)));
    let mut by_file: IndexMap<String, TestFile> = IndexMap::new();
    for h in ordered {
        let g = by_file.entry(s(h.get("file"))).or_insert_with(|| TestFile {
            file: s(h.get("file")),
            line: num(h.get("line")),
            hops: num(h.get("hops")),
            evidence: truthy(h.get("evidence")),
            via: Vec::new(),
        });
        let symbol = h.get("symbol").and_then(Value::as_str).unwrap_or("");
        if !symbol.is_empty() && symbol != "(referenced)" && !g.via.iter().any(|v| v == symbol) {
            g.via.push(symbol.to_string());
        }
    }
    let mut out: Vec<TestFile> = by_file.into_values().collect();
    out.sort_by(|a, b| {
        by_evidence_then_hops((a.evidence, a.hops), (b.evidence, b.hops)).then_with(|| locale_compare(&a.file, &b.file))
    });
    out
}

const MAX_VIA: usize = 3;

/// `formatViaAgent(via)`.
pub(super) fn format_via_agent(via: &[String]) -> String {
    if via.is_empty() {
        return String::new();
    }
    let more = if via.len() > MAX_VIA { format!("(+{})", via.len() - MAX_VIA) } else { String::new() };
    format!("\tvia={}{more}", via[..via.len().min(MAX_VIA)].join(","))
}

/// `formatViaHuman(via)`.
pub(super) fn format_via_human(via: &[String]) -> String {
    if via.is_empty() {
        return String::new();
    }
    let more = if via.len() > MAX_VIA { format!(" (+{} more)", via.len() - MAX_VIA) } else { String::new() };
    format!(", via {}{more}", via[..via.len().min(MAX_VIA)].join(", "))
}

/// `hopLabelHuman(hops, evidence)`.
pub(super) fn hop_label_human(hops: f64, evidence: bool) -> String {
    if evidence {
        "same-file candidate".into()
    } else if hops == -1.0 {
        "via import".into()
    } else if hops == 0.0 {
        "calls directly".into()
    } else {
        format!("{} hop{} away", js_number(hops), if hops > 1.0 { "s" } else { "" })
    }
}

fn test_find(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let target = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let depth = parse_int(opt_str(inv, "depth").filter(|d| !d.is_empty()).unwrap_or("1"));
    let depth = if depth.is_nan() { depth } else { depth.max(1.0).min(3.0) };

    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("target".into(), json!(target));
    let resolved = call_graph_verb(&project_root, &scope, "graph.resolve", payload)?;
    let symbols: Vec<String> =
        resolved.get("symbols").and_then(Value::as_array).map(|a| a.iter().map(|x| s(Some(x))).collect()).unwrap_or_default();
    if symbols.is_empty() {
        let as_file = resolved.get("resolvedAsFile") == Some(&Value::Bool(true));
        log(&if as_file { format!("No symbols found in file: {target}") } else { format!("Symbol not found: {target}") });
        return Ok(1);
    }

    let mut payload = Map::new();
    payload.insert("symbols".into(), json!(symbols));
    payload.insert("depth".into(), if depth.is_nan() { Value::Null } else { json!(depth as i64) });
    payload.insert("families".into(), resolved.get("symbolFamilies").cloned().unwrap_or(Value::Null));
    let resp = call_graph_verb(&project_root, &scope, "graph.tests", payload)?;
    let tests = resp.get("hits").and_then(Value::as_array).cloned().unwrap_or_default();
    if tests.is_empty() {
        log(&format!("No tests found for {target}."));
        return Ok(0);
    }

    let rel = |p: &str| p.strip_prefix(&crate::walk::node_path::with_sep(&project_root)).unwrap_or(p).to_string();
    let grouped = group_test_hits_by_file(&tests);
    let mut lines = Vec::new();
    if agent {
        for t in &grouped {
            lines.push(format!(
                "{}:{}\t{}{}",
                rel(&t.file),
                js_number(t.line + 1.0),
                hop_label_agent(t.hops, t.evidence),
                format_via_agent(&t.via)
            ));
        }
    } else {
        lines.push(format!("Tests for {target}:\n"));
        for t in &grouped {
            lines.push(format!(
                "  {}:{}  ({}{})",
                rel(&t.file),
                js_number(t.line + 1.0),
                hop_label_human(t.hops, t.evidence),
                format_via_human(&t.via)
            ));
        }
    }
    log(&lines.join("\n"));
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_file_best_hit_first() {
        let hits = vec![
            json!({"file": "/r/b.test.ts", "line": 9, "hops": 2, "symbol": "h"}),
            json!({"file": "/r/b.test.ts", "line": 3, "hops": 0, "symbol": "(referenced)"}),
            json!({"file": "/r/a.test.ts", "line": 1, "hops": -1, "symbol": "x"}),
            json!({"file": "/r/c.test.ts", "line": 4, "hops": 0, "evidence": "file-candidate", "symbol": "y"}),
            json!({"file": "/r/b.test.ts", "line": 5, "hops": 1, "symbol": "h"}),
        ];
        let g = group_test_hits_by_file(&hits);
        let files: Vec<&str> = g.iter().map(|t| t.file.as_str()).collect();
        assert_eq!(files, ["/r/b.test.ts", "/r/a.test.ts", "/r/c.test.ts"]);
        assert_eq!((g[0].line, g[0].hops, g[0].via.clone()), (3.0, 0.0, vec!["h".to_string()]));
    }

    #[test]
    fn via_and_hop_labels() {
        let via: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).to_vec();
        assert_eq!(format_via_agent(&via), "\tvia=a,b,c(+2)");
        assert_eq!(format_via_human(&via[..2]), ", via a, b");
        assert_eq!(format_via_human(&via), ", via a, b, c (+2 more)");
        assert_eq!(format_via_agent(&[]), "");
        assert_eq!(hop_label_human(1.0, false), "1 hop away");
        assert_eq!(hop_label_human(3.0, false), "3 hops away");
        assert_eq!(hop_label_human(-1.0, false), "via import");
        assert_eq!(hop_label_human(0.0, true), "same-file candidate");
    }
}
