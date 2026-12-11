//! `handleTraceCalls`, with `traceResult` (`mcp-results.ts`) and the
//! coverage helpers of `trace-evidence.ts` it needs: `normalizeTraceMetadata`,
//! `withTraceDisplayCoverage`, `traceEvidenceNote` and the public spans.

use crate::cli::read::common::graph_work_note;
use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::tools::{err, ok, tool_error};
use crate::cli::out::js_number;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use serde_json::{Map, Value, json};

const STAGES: [&str; 9] = [
    "center_candidates",
    "caller_rows",
    "callee_spellings",
    "callee_candidates",
    "importer_files",
    "caller_expansion",
    "display_callees",
    "display_importers",
    "display_callers",
];

fn f(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn truthy(v: Option<&Value>) -> bool {
    crate::cli::footer::truthy(v)
}

/// `emptySummary(unknown)`.
fn empty_summary(unknown: bool) -> Value {
    json!({"status": if unknown { "unknown" } else { "complete" }, "operations": 0, "observed": 0, "retained": 0,
        "filteredByPolicy": 0, "limit": null, "limitedOperations": 0,
        "reasons": if unknown { json!(["legacy_metadata_unavailable"]) } else { json!([]) },
        "omitted": {"exact": if unknown { Value::Null } else { json!(0) }, "lowerBound": 0}})
}

/// `normalizeTraceMetadata(graph, effectiveDepth)`: absent producer metadata
/// never implies completeness.
fn normalize_coverage(graph: &Value, effective_depth: f64) -> Value {
    let given = graph.get("coverage").filter(|c| !c.is_null());
    let mut stages = Map::new();
    for s in STAGES {
        let summary = given.and_then(|c| c.get("stages")).and_then(|st| st.get(s)).filter(|v| !v.is_null());
        stages.insert(s.into(), summary.cloned().unwrap_or_else(|| empty_summary(true)));
    }
    let mut coverage = match given {
        Some(Value::Object(c)) => c.clone(),
        _ => {
            let mut fresh = Map::new();
            for s in STAGES {
                fresh.insert(s.into(), empty_summary(false));
            }
            json!({"version": 1, "requestedDepth": null, "effectiveDepth": num(effective_depth), "scope": "indexed",
                "depthSemantics": "requested_boundary", "stages": fresh})
            .as_object()
            .cloned()
            .unwrap_or_default()
        }
    };
    coverage.insert("stages".into(), Value::Object(stages));
    Value::Object(coverage)
}

/// `withTraceDisplayCoverage(coverage, stage, observed, retained, limit,
/// filteredByPolicy)` with `addTraceCoverageObservation`.
fn with_display_coverage(coverage: &mut Value, stage: &str, observed: f64, retained: f64, limit: Option<f64>, filtered: f64) {
    let omitted = (observed - retained - filtered).max(0.0);
    let stages = &mut coverage["stages"];
    if f(stages[stage].get("operations")) == 0.0 {
        stages[stage] = empty_summary(false);
    }
    let prior = stages[stage].clone();
    let status = if omitted > 0.0 { "partial" } else { "complete" };
    let prior_status = prior["status"].as_str().unwrap_or("");
    let combined = if prior_status == "unknown" {
        "unknown"
    } else if prior_status == "partial" || status == "partial" {
        "partial"
    } else {
        "complete"
    };
    let limit_value = limit.map(num).unwrap_or(Value::Null);
    let limit = if f(prior.get("operations")) == 0.0 || prior["limit"] == limit_value { limit_value } else { Value::Null };
    let mut reasons: Vec<Value> = prior["reasons"].as_array().cloned().unwrap_or_default();
    if omitted > 0.0 && !reasons.contains(&json!("display_limit")) {
        reasons.push(json!("display_limit"));
    }
    let exact = match prior["omitted"].get("exact") {
        Some(Value::Null) | None => Value::Null,
        Some(e) => num(f(Some(e)) + omitted),
    };
    let mut summary = Map::new();
    summary.insert("status".into(), json!(combined));
    summary.insert("operations".into(), num(f(prior.get("operations")) + 1.0));
    summary.insert("observed".into(), num(f(prior.get("observed")) + observed));
    summary.insert("retained".into(), num(f(prior.get("retained")) + retained));
    summary.insert("filteredByPolicy".into(), num(f(prior.get("filteredByPolicy")) + filtered));
    if let Some(d) = prior.get("duplicateRows") {
        summary.insert("duplicateRows".into(), num(f(Some(d))));
    }
    summary.insert("limit".into(), limit);
    summary.insert("limitedOperations".into(), num(f(prior.get("limitedOperations")) + if omitted > 0.0 { 1.0 } else { 0.0 }));
    summary.insert("reasons".into(), Value::Array(reasons));
    summary.insert("omitted".into(), json!({"exact": exact, "lowerBound": num(f(prior["omitted"].get("lowerBound")) + omitted)}));
    stages[stage] = Value::Object(summary);
}

/// `publicSpan(span)`: lines 1-based.
fn public_span(span: &Value) -> Value {
    let Some(o) = span.as_object() else { return Value::Null };
    let mut out = o.clone();
    out.insert("startLine".into(), num(f(o.get("startLine")) + 1.0));
    let end = o.get("endLine").filter(|e| !e.is_null()).map(|e| num(f(Some(e)) + 1.0)).unwrap_or(Value::Null);
    out.insert("endLine".into(), end);
    Value::Object(out)
}

/// `{...value, [key]: publicSpan(value[key])}`.
fn with_public(value: &Value, keys: &[&str]) -> Value {
    let mut out = value.as_object().cloned().unwrap_or_default();
    for k in keys {
        let span = out.get(*k).cloned().unwrap_or(Value::Null);
        out.insert((*k).into(), public_span(&span));
    }
    Value::Object(out)
}

/// `nodeResult(node)`.
fn node_result(node: &Value) -> Value {
    let file = node.get("file").filter(|v| truthy(Some(v)));
    let mut out = Map::new();
    out.insert("symbol".into(), node.get("symbol").cloned().unwrap_or(Value::Null));
    out.insert(
        "location".into(),
        file.map(|p| json!({"path": p, "line": num(f(node.get("line")) + 1.0)})).unwrap_or(Value::Null),
    );
    out.insert("role".into(), node.get("role").cloned().unwrap_or(Value::Null));
    let resolution = if file.is_some() {
        "indexed"
    } else if node.get("resolution") == Some(&json!("ambiguous-member")) {
        "ambiguous_member"
    } else {
        "not_indexed"
    };
    out.insert("resolution".into(), json!(resolution));
    for k in ["edgeKind", "confidence"] {
        if let Some(v) = node.get(k).filter(|v| truthy(Some(v))) {
            out.insert(k.into(), v.clone());
        }
    }
    let evidence = node.get("evidence").filter(|v| truthy(Some(v))).map(|e| with_public(e, &["sourceChunk", "targetCandidate"]));
    out.insert("evidence".into(), evidence.unwrap_or(Value::Null));
    Value::Object(out)
}

fn arr(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `traceResult(symbol, root, graph, effectiveDepth)`.
fn trace_result(symbol: &str, root: &str, graph: &Value, effective_depth: f64) -> Value {
    let mut coverage = normalize_coverage(graph, effective_depth);
    let selection = graph
        .get("centerSelection")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| json!({"referenceSpelling": "", "targetCandidate": null, "selectionBasis": "unknown"}));
    fn visit(trees: &[Value], depth: u64, parent: Option<usize>, out: &mut Vec<Value>) {
        for t in trees {
            let index = out.len();
            out.push(json!({"node": node_result(&t["node"]), "depth": depth, "parentIndex": parent}));
            visit(&arr(t.get("callers")), depth + 1, Some(index), out);
        }
    }
    let mut callers = vec![];
    visit(&arr(graph.get("callerTree")), 1, None, &mut callers);
    let center_file = graph.get("center").and_then(|c| c.get("file")).cloned();
    let all_importers = arr(graph.get("importers"));
    let importers: Vec<Value> = all_importers.iter().filter(|p| Some(*p) != center_file.as_ref()).cloned().collect();
    let callees = arr(graph.get("callees"));
    let (nc, ni, nall) = (callees.len() as f64, importers.len() as f64, all_importers.len() as f64);
    with_display_coverage(&mut coverage, "display_callees", nc, nc.min(15.0), Some(15.0), 0.0);
    with_display_coverage(&mut coverage, "display_importers", nall, ni.min(10.0), Some(10.0), nall - ni);
    with_display_coverage(&mut coverage, "display_callers", callers.len() as f64, callers.len() as f64, None, 0.0);
    let center = graph.get("center").filter(|c| !c.is_null());
    json!({
        "schemaVersion": 1,
        "symbol": symbol,
        "root": root,
        "found": center.is_some(),
        "center": center.map(node_result).unwrap_or(Value::Null),
        "callers": callers,
        "callees": callees.iter().take(15).map(node_result).collect::<Vec<_>>(),
        "importers": importers.iter().take(10).cloned().collect::<Vec<_>>(),
        "omittedCallees": num((nc - 15.0).max(0.0)),
        "omittedImporters": num((ni - 10.0).max(0.0)),
        "approximate": true,
        "evidenceVersion": 1,
        "centerSelection": with_public(&selection, &["targetCandidate"]),
        "coverage": coverage,
    })
}

/// `traceEvidenceNote(coverage)`.
fn trace_evidence_note(coverage: &Value) -> String {
    let mut details: Vec<String> = vec![];
    let mut legacy = false;
    for stage in STAGES {
        let s = &coverage["stages"][stage];
        let reasons: Vec<String> = arr(s.get("reasons")).iter().map(js_string).collect();
        if reasons.iter().any(|r| r == "legacy_metadata_unavailable") {
            legacy = true;
            continue;
        }
        let duplicates = f(s.get("duplicateRows"));
        let filtered = f(s.get("filteredByPolicy"));
        if s["status"] == "complete" && filtered == 0.0 && duplicates == 0.0 {
            continue;
        }
        let omissions = match s["omitted"].get("exact") {
            Some(Value::Null) | None => format!("omitted unknown (at least {})", js_string(&s["omitted"]["lowerBound"])),
            Some(e) => format!("omitted {}", js_string(e)),
        };
        let why =
            if reasons.iter().any(|r| r == "first_match_exhaustion_unknown") { "first-match candidate enumeration unprobed".into() } else { reasons.join(", ") };
        details.push(format!(
            "{stage}: {}, observed {}, retained {}{}, {omissions}{}{}{}",
            js_string(&s["status"]),
            js_string(&s["observed"]),
            js_string(&s["retained"]),
            if s["limit"].is_null() { String::new() } else { format!(", limit {}", js_string(&s["limit"])) },
            if filtered > 0.0 { format!(", policy-filtered {}", js_number(filtered)) } else { String::new() },
            if duplicates != 0.0 { format!(", duplicate rows {}", js_number(duplicates)) } else { String::new() },
            if why.is_empty() { String::new() } else { format!(" ({why})") },
        ));
    }
    if legacy {
        details.insert(0, "legacy producer coverage unknown".into());
    }
    details.push(graph_work_note(coverage.get("work")));
    let joined = details.join("; ");
    format!(
        "Indexed references and candidate chunks; importers are text-match candidates; legacy kinds/confidence do not prove calls or target bindings. Coverage within indexed scope and depth {}: {}.",
        js_string(&coverage["effectiveDepth"]),
        if joined.is_empty() { "complete for observed operations".to_string() } else { joined }
    )
}

/// `handleTraceCalls`.
pub fn trace_calls(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    let symbol = args.get("symbol").and_then(Value::as_str).unwrap_or("").to_string();
    if symbol.is_empty() {
        return Ok(err("Missing required parameter: symbol"));
    }
    let Some(root) = resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
        return Ok(err("Project not added to gmax yet. Ask the person before indexing it with `gmax add`."));
    };
    exec::ensure_watcher(ctx, Some(&root));
    Ok(trace(exec, ctx, args, &symbol, &root).unwrap_or_else(|e| tool_error("Trace failed", &e)))
}

fn trace(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, symbol: &str, root: &str) -> Result<Value, Failure> {
    let raw = args.get("depth").and_then(Value::as_f64);
    let requested = match raw {
        Some(d) if d.is_finite() && d > 0.0 => num(d),
        None => json!(1),
        _ => Value::Null,
    };
    let depth = raw.filter(|d| *d != 0.0 && !d.is_nan()).unwrap_or(1.0).clamp(1.0, 3.0);
    let mut payload = Map::new();
    payload.insert("target".into(), json!(symbol));
    payload.insert("hops".into(), num(depth));
    payload.insert("requestedDepth".into(), requested);
    let resp = exec::graph_verb(exec, ctx, "graph.trace", root, payload)?;
    let graph = resp.get("graph").cloned().unwrap_or(Value::Null);
    let structured = trace_result(symbol, root, &graph, depth.trunc());
    let note = trace_evidence_note(&structured["coverage"]);
    let Some(center) = graph.get("center").filter(|c| truthy(Some(c))) else {
        return Ok(ok(
            &format!(
                "Symbol '{symbol}' not found in the index. Check `gmax status` to see which projects are indexed, or try `gmax search {symbol}` to find similar symbols.\n{note}"
            ),
            Some(structured),
        ));
    };
    let line = |n: &Value| js_number(f(n.get("line")) + 1.0);
    let s = |v: Option<&Value>| v.map(js_string).unwrap_or_else(|| "undefined".into());
    let rel = |p: &str| match p.strip_prefix(root) {
        Some(rest) => rest.chars().skip(1).collect(),
        None => p.to_string(),
    };
    let mut lines = vec![format!("{} [{}] {}:{}", s(center.get("symbol")), s(center.get("role")), s(center.get("file")), line(center))];
    let center_file = center.get("file").cloned().unwrap_or(Value::Null);
    let importers: Vec<String> = arr(graph.get("importers")).iter().filter(|p| **p != center_file).map(js_string).collect();
    if !importers.is_empty() {
        lines.push("Imported by:".into());
        for imp in importers.iter().take(10) {
            lines.push(format!("  {}", rel(imp)));
        }
    }
    fn tree(trees: &[Value], indent: usize, root: &str, lines: &mut Vec<String>) {
        for t in trees {
            let node = &t["node"];
            let file = node.get("file").map(js_string).unwrap_or_default();
            let rel = match file.strip_prefix(root) {
                Some(rest) => rest.chars().skip(1).collect(),
                None => file.clone(),
            };
            let symbol = node.get("symbol").map(js_string).unwrap_or_default();
            lines.push(format!("{}<- {symbol} {rel}:{}", "  ".repeat(indent), js_number(f(node.get("line")) + 1.0)));
            tree(&arr(t.get("callers")), indent + 1, root, lines);
        }
    }
    let callers = arr(graph.get("callerTree"));
    if callers.is_empty() {
        lines.push("Callers: none".into());
    } else {
        lines.push("Callers:".into());
        tree(&callers, 1, root, &mut lines);
    }
    let callees = arr(graph.get("callees"));
    if callees.is_empty() {
        lines.push("Calls: none".into());
    } else {
        lines.push("Calls:".into());
        for c in callees.iter().take(15) {
            if let Some(file) = c.get("file").filter(|v| truthy(Some(v))) {
                lines.push(format!("  -> {} {}:{}", s(c.get("symbol")), rel(&js_string(file)), line(c)));
            } else {
                let why = if c.get("resolution") == Some(&json!("ambiguous-member")) { "receiver unresolved" } else { "not indexed" };
                lines.push(format!("  -> {} ({why})", s(c.get("symbol"))));
            }
        }
        if callees.len() > 15 {
            lines.push(format!("  (+{} more)", callees.len() - 15));
        }
    }
    lines.push(note);
    Ok(ok(&lines.join("\n"), Some(structured)))
}
