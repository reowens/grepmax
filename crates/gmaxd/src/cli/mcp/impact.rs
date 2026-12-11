//! `handleImpactAnalysis`: `resolveTarget`, then `graph.dependents` and
//! `findTestsForSymbols` together, flat or as the CLI's agent rollup.

use super::exec::{self, Exec, StoreCtx, resolve_mcp_project};
use super::graph::str_arg;
use super::tools::{err, ok, tool_error};
use crate::cli::footer::truthy;
use crate::cli::out::js_number;
use crate::cli::read::impact::{Dependent, RollupOpts, build_rollup, format_rollup_agent};
use crate::cli::read::peek::hop_label_agent;
use crate::cli::store_access::{Failure, js_string};
use crate::daemon::commands::documents::contract::js_number as num;
use crate::verbs::surprises::is_test_path;
use serde_json::{Map, Value, json};

fn s(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

fn n(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// `Math.min(Math.max(Number(v) || fallback, 1), max)`.
fn clamp(args: &Map<String, Value>, key: &str, fallback: f64, max: f64) -> f64 {
    args.get(key).and_then(Value::as_f64).filter(|n| *n != 0.0 && !n.is_nan()).unwrap_or(fallback).max(1.0).min(max)
}

fn contained(root: &str, target: &str) -> Result<String, Failure> {
    crate::paths::resolve_contained_path(root, target, Default::default()).map_err(|e| Failure::Error(e.to_string()))
}

/// `handleImpactAnalysis`.
pub fn impact_analysis(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>) -> Result<Value, Failure> {
    exec::ensure_watcher(ctx, None);
    let target = str_arg(args, "target");
    if target.is_empty() {
        return Ok(err("Missing required parameter: target"));
    }
    Ok(impact(exec, ctx, args, &target).unwrap_or_else(|f| tool_error("Impact analysis failed", &f)))
}

fn impact(exec: &Exec, ctx: &StoreCtx, args: &Map<String, Value>, target: &str) -> Result<Value, Failure> {
    let depth = clamp(args, "depth", 1.0, 3.0);
    let rollup = args.get("rollup") == Some(&Value::Bool(true));
    let top = clamp(args, "top", 10.0, 100.0);
    let Some(root) = resolve_mcp_project(None, &ctx.root, &ctx.projects).map(|p| p.root().to_string()) else {
        return Ok(err("Project not added to gmax yet."));
    };
    // `containMcpTarget(root, target)`.
    let scoped = if target.starts_with('/') || target.contains('/') || target.contains('\\') {
        contained(&root, target)?
    } else {
        target.to_string()
    };
    let mut payload = Map::new();
    payload.insert("target".into(), json!(scoped));
    let resolved = exec::graph_verb(exec, ctx, "graph.resolve", &root, payload)?;
    let symbols: Vec<String> = resolved.get("symbols").and_then(Value::as_array).into_iter().flatten().map(js_string).collect();
    let families = resolved.get("symbolFamilies").filter(|f| !f.is_null()).cloned().unwrap_or(Value::Null);
    if symbols.is_empty() {
        return Ok(ok(&format!("No symbols found for: {target}"), None));
    }
    let target_path = if resolved.get("resolvedAsFile") == Some(&Value::Bool(true)) { Some(contained(&root, &scoped)?) } else { None };

    let mut dependents = Map::new();
    dependents.insert("symbols".into(), json!(symbols));
    dependents.insert("detailed".into(), json!(rollup));
    if let Some(p) = &target_path {
        dependents.insert("excludePaths".into(), json!([p]));
    }
    if rollup {
        dependents.insert("limit".into(), num((top * 10.0).max(100.0).min(500.0)));
    }
    dependents.insert("families".into(), families.clone());
    let mut tests = Map::new();
    tests.insert("symbols".into(), json!(symbols));
    tests.insert("depth".into(), num(depth));
    tests.insert("families".into(), families);
    // Both verbs start together (`Promise.all`), so both stages come first.
    exec.stage("Reading graph.dependents");
    exec.stage("Reading graph.tests");
    let deps = exec::graph_read(exec, ctx, "graph.dependents", &root, dependents)?;
    let tests = exec::graph_read(exec, ctx, "graph.tests", &root, tests)?;
    let deps: Vec<Value> = deps.get("dependents").and_then(Value::as_array).cloned().unwrap_or_default();
    let tests: Vec<Value> = tests.get("hits").and_then(Value::as_array).cloned().unwrap_or_default();

    if rollup {
        let deps: Vec<Dependent> = deps.iter().map(Dependent::from_json).collect();
        let r = build_rollup(&symbols, &deps, &tests, &root, top as usize);
        return Ok(ok(&format_rollup_agent(&r, &RollupOpts { target, root: &root, include_tests: true }), None));
    }

    let prefix = format!("{root}/");
    let rel = |p: &str| p.strip_prefix(&prefix).map(String::from).unwrap_or_else(|| p.to_string());
    let non_test: Vec<&Value> = deps.iter().filter(|d| !is_test_path(&s(d.get("file")))).collect();
    let mut sections = vec![format!("Impact analysis for {target}:\n")];
    if non_test.is_empty() {
        sections.push("Dependents: none found".into());
    } else {
        sections.push(format!("Dependents ({}):", non_test.len()));
        for d in &non_test {
            sections.push(format!("  {} ({} shared)", rel(&s(d.get("file"))), s(d.get("sharedSymbols"))));
        }
    }
    sections.push(String::new());
    if tests.is_empty() {
        sections.push("Affected tests: none found".into());
    } else {
        sections.push(format!("Affected tests ({}):", tests.len()));
        for t in &tests {
            let hop = hop_label_agent(n(t.get("hops")), truthy(t.get("evidence")));
            sections.push(format!("  {}:{} {} ({hop})", rel(&s(t.get("file"))), js_number(n(t.get("line")) + 1.0), s(t.get("symbol"))));
        }
    }
    Ok(ok(&sections.join("\n"), None))
}
