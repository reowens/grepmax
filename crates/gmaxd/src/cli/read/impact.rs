//! `src/commands/impact.ts`: the files that depend on a symbol or a file's
//! symbols, and the tests that reach them; with `--rollup` (the default for
//! a file target) grouped by export and package (`impact-rollup.ts`).

use super::common::*;
use super::peek::hop_label_agent;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use crate::verbs::locale_compare;
use crate::verbs::surprises::is_test_path;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use super::test_find::{format_via_agent, format_via_human, group_test_hits_by_file, hop_label_human, TestFile};

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match impact(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Impact analysis failed:", &f),
    }
}

/// `relativeToProject(projectRoot, filePath)`.
fn rel_to(root: &str, p: &str) -> String {
    match p.strip_prefix(&crate::walk::node_path::with_sep(root)) {
        Some(rest) => rest.to_string(),
        None => p.to_string(),
    }
}

/// A `DependentHit` or `DetailedDependentHit`.
#[derive(Clone)]
pub(crate) struct Dependent {
    file: String,
    shared: Value,
    symbols: Vec<String>,
}

impl Dependent {
    pub(crate) fn from_json(v: &Value) -> Dependent {
        Dependent {
            file: s(v.get("file")),
            shared: v.get("sharedSymbols").cloned().unwrap_or(Value::Null),
            symbols: strings(v.get("symbols")),
        }
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().map(|x| s(Some(x))).collect()).unwrap_or_default()
}

fn impact(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let target = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let depth_arg = opt_str(inv, "depth").filter(|d| !d.is_empty()).unwrap_or("1");
    let depth = parse_int(depth_arg);
    let depth = if depth.is_nan() { depth } else { depth.max(1.0).min(3.0) };
    let include_tests = inv.opts.get("tests") != Some(&Value::Bool(false));
    let top_arg = opt_str(inv, "top").filter(|d| !d.is_empty()).unwrap_or("10");
    let top = match parse_int(top_arg) {
        n if n.is_nan() || n == 0.0 => 10.0,
        n => n.max(1.0).min(100.0),
    };
    let st = Style::stdout();

    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let mut payload = Map::new();
    payload.insert("target".into(), json!(target));
    let resolved = call_graph_verb(&project_root, &scope, "graph.resolve", payload)?;
    let symbols = strings(resolved.get("symbols"));
    let as_file = resolved.get("resolvedAsFile") == Some(&Value::Bool(true));
    let families = resolved.get("symbolFamilies").cloned().unwrap_or(Value::Null);
    if symbols.is_empty() {
        log(&if as_file {
            format!("No symbols found in file: {target}")
        } else {
            symbol_not_found_lines(&target, agent, st).join("\n")
        });
        return Ok(1);
    }

    let target_path = as_file.then(|| {
        if target.starts_with('/') { target.clone() } else { crate::paths::resolve(&project_root, &target) }
    });
    let use_rollup = !flag(inv, "flat") && ((as_file && !agent) || inv.opts.get("rollup") == Some(&Value::Bool(true)));
    let rollup_limit = (top * 10.0).max(100.0).min(500.0);

    let mut payload = Map::new();
    payload.insert("symbols".into(), json!(symbols));
    payload.insert("detailed".into(), json!(use_rollup));
    if let Some(p) = &target_path {
        payload.insert("excludePaths".into(), json!([p]));
    }
    if use_rollup {
        payload.insert("limit".into(), json!(rollup_limit as i64));
    }
    payload.insert("families".into(), families.clone());
    let resp = call_graph_verb(&project_root, &scope, "graph.dependents", payload)?;
    let dependents: Vec<Dependent> =
        resp.get("dependents").and_then(Value::as_array).into_iter().flatten().map(Dependent::from_json).collect();
    let tests: Vec<Value> = if include_tests {
        let mut payload = Map::new();
        payload.insert("symbols".into(), json!(symbols));
        payload.insert("depth".into(), if depth.is_nan() { Value::Null } else { json!(depth as i64) });
        payload.insert("families".into(), families);
        let resp = call_graph_verb(&project_root, &scope, "graph.tests", payload)?;
        resp.get("hits").and_then(Value::as_array).cloned().unwrap_or_default()
    } else {
        Vec::new()
    };

    if use_rollup {
        let rollup = build_rollup(&symbols, &dependents, &tests, &project_root, top as usize);
        let opts = RollupOpts { target: &target, root: &project_root, include_tests };
        log(&if agent { format_rollup_agent(&rollup, &opts) } else { format_rollup_human(&rollup, &opts) });
        return Ok(0);
    }

    let non_test: Vec<&Dependent> = dependents.iter().filter(|d| !is_test_path(&d.file)).collect();
    let grouped = group_test_hits_by_file(&tests);
    let rel = |p: &str| rel_to(&project_root, p);
    let mut lines: Vec<String> = Vec::new();
    if agent {
        for d in &non_test {
            lines.push(format!("dep: {}\t{}", rel(&d.file), s(Some(&d.shared))));
        }
        for t in &grouped {
            lines.push(format!(
                "test: {}:{}\t{}{}",
                rel(&t.file),
                js_number(t.line + 1.0),
                hop_label_agent(t.hops, t.evidence),
                format_via_agent(&t.via)
            ));
        }
        if non_test.is_empty() && tests.is_empty() {
            lines.push("(no impact detected)".into());
        }
    } else {
        lines.push(format!("Impact analysis for {target}:\n"));
        if non_test.is_empty() {
            lines.push("Direct dependents: none found".into());
        } else {
            lines.push(format!("Direct dependents ({}):", non_test.len()));
            for d in &non_test {
                let n = num(Some(&d.shared));
                lines.push(format!(
                    "  {} ({} shared symbol{})",
                    pad_end(&rel(&d.file), 45),
                    s(Some(&d.shared)),
                    if n > 1.0 { "s" } else { "" }
                ));
            }
        }
        if include_tests {
            lines.push(String::new());
            if grouped.is_empty() {
                lines.push("Affected tests: none found".into());
            } else {
                lines.push(format!("Affected tests ({}):", grouped.len()));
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
        }
    }
    log(&lines.join("\n"));
    Ok(0)
}

// ---------- impact-rollup.ts ----------

struct ExportRollup {
    symbol: String,
    count: usize,
    top: Vec<Dependent>,
}

struct PackageRollup {
    name: String,
    count: usize,
    symbols: Vec<String>,
    top: Vec<Dependent>,
}

pub(crate) struct Rollup {
    target_symbols: usize,
    production: Vec<Dependent>,
    packages: Vec<PackageRollup>,
    exports: Vec<ExportRollup>,
    tests: Vec<TestFile>,
    top_dependents: Vec<Dependent>,
    top_tests: Vec<TestFile>,
}

pub(crate) struct RollupOpts<'a> {
    pub(crate) target: &'a str,
    pub(crate) root: &'a str,
    pub(crate) include_tests: bool,
}

/// `impactPackageBucket(projectRoot, filePath)`.
fn package_bucket(root: &str, file: &str) -> String {
    let rel = rel_to(root, file).replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["packages", pkg, ..] => format!("packages/{pkg}"),
        [first, ..] => first.to_string(),
        [] => {
            let base = std::path::Path::new(file).file_name().map(|b| b.to_string_lossy().into_owned()).unwrap_or_default();
            if base.is_empty() { ".".into() } else { base }
        }
    }
}

/// `sortDetailedDependents(dependents)`: most shared symbols first.
fn sort_dependents(deps: &mut [Dependent]) {
    deps.sort_by(|a, b| {
        num(Some(&b.shared))
            .partial_cmp(&num(Some(&a.shared)))
            .unwrap_or(Ordering::Equal)
            .then_with(|| locale_compare(&a.file, &b.file))
    });
}

/// `buildImpactRollup({targetSymbols, dependents, tests, projectRoot, top})`.
pub(crate) fn build_rollup(targets: &[String], deps: &[Dependent], tests: &[Value], root: &str, top: usize) -> Rollup {
    let top = top.max(1);
    let mut production: Vec<Dependent> = deps.iter().filter(|d| !is_test_path(&d.file)).cloned().collect();
    sort_dependents(&mut production);
    let tests = group_test_hits_by_file(tests);

    let mut exports: Vec<ExportRollup> = targets
        .iter()
        .map(|symbol| {
            let matches: Vec<Dependent> = production.iter().filter(|d| d.symbols.contains(symbol)).cloned().collect();
            ExportRollup { symbol: symbol.clone(), count: matches.len(), top: matches.into_iter().take(top).collect() }
        })
        .collect();
    exports.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| locale_compare(&a.symbol, &b.symbol)));

    let mut by_package: IndexMap<String, (Vec<Dependent>, IndexSet<String>)> = IndexMap::new();
    for dep in &production {
        let entry = by_package.entry(package_bucket(root, &dep.file)).or_default();
        entry.0.push(dep.clone());
        entry.1.extend(dep.symbols.iter().cloned());
    }
    let mut packages: Vec<PackageRollup> = by_package
        .into_iter()
        .map(|(name, (mut deps, symbols))| {
            let mut symbols: Vec<String> = symbols.into_iter().collect();
            symbols.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let count = deps.len();
            sort_dependents(&mut deps);
            deps.truncate(top);
            PackageRollup { name, count, symbols, top: deps }
        })
        .collect();
    packages.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| locale_compare(&a.name, &b.name)));

    Rollup {
        target_symbols: targets.len(),
        top_dependents: production.iter().take(top).cloned().collect(),
        top_tests: tests.iter().take(top).cloned().collect(),
        production,
        packages,
        exports,
        tests,
    }
}

/// `symbolsLabel(symbols)`.
fn symbols_label(symbols: &[String]) -> String {
    if symbols.len() <= 3 {
        return symbols.join(",");
    }
    format!("{}(+{})", symbols[..3].join(","), symbols.len() - 3)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// `formatImpactRollupHuman(rollup, {target, projectRoot, includeTests})`.
fn format_rollup_human(r: &Rollup, o: &RollupOpts) -> String {
    let rel = |p: &str| rel_to(o.root, p);
    let mut lines = vec![format!("Impact rollup for {}:", o.target), String::new(), "Summary:".into()];
    lines.push(format!("  Exports: {}", r.target_symbols));
    lines.push(format!("  Production dependents: {}", r.production.len()));
    lines.push(format!("  Packages: {}", r.packages.len()));
    if o.include_tests {
        lines.push(format!("  Affected tests: {}", r.tests.len()));
    }
    lines.push(String::new());
    lines.push(format!("Exports ({}):", r.exports.len()));
    for ex in &r.exports {
        lines.push(format!("  {}  {}", ex.symbol, plural(ex.count, "dependent")));
        for dep in &ex.top {
            lines.push(format!("    {}", rel(&dep.file)));
        }
    }
    lines.push(String::new());
    lines.push(format!("Packages ({}):", r.packages.len()));
    if r.packages.is_empty() {
        lines.push("  none".into());
    }
    for pkg in &r.packages {
        lines.push(format!("  {}  {}  symbols:{}", pkg.name, plural(pkg.count, "file"), symbols_label(&pkg.symbols)));
        for dep in &pkg.top {
            lines.push(format!("    {} ({})", rel(&dep.file), symbols_label(&dep.symbols)));
        }
    }
    lines.push(String::new());
    lines.push(format!("Top dependents ({}):", r.top_dependents.len()));
    if r.top_dependents.is_empty() {
        lines.push("  none".into());
    }
    for dep in &r.top_dependents {
        lines.push(format!("  {} ({})", rel(&dep.file), symbols_label(&dep.symbols)));
    }
    if o.include_tests {
        lines.push(String::new());
        lines.push(format!("Affected tests ({}):", r.tests.len()));
        if r.top_tests.is_empty() {
            lines.push("  none".into());
        }
        for t in &r.top_tests {
            lines.push(format!(
                "  {}:{}  ({}{})",
                rel(&t.file),
                js_number(t.line + 1.0),
                hop_label_human(t.hops, t.evidence),
                format_via_human(&t.via)
            ));
        }
    }
    lines.join("\n")
}

/// `formatImpactRollupAgent(rollup, {target, projectRoot, includeTests})`.
pub(crate) fn format_rollup_agent(r: &Rollup, o: &RollupOpts) -> String {
    let rel = |p: &str| rel_to(o.root, p);
    let tests = if o.include_tests { r.tests.len().to_string() } else { "skipped".into() };
    let mut lines = vec![format!(
        "summary\ttarget={}\texports={}\tdeps={}\tpackages={}\ttests={tests}",
        o.target,
        r.target_symbols,
        r.production.len(),
        r.packages.len()
    )];
    for ex in &r.exports {
        lines.push(format!("export\t{}\tdeps={}", ex.symbol, ex.count));
    }
    for pkg in &r.packages {
        lines.push(format!("pkg\t{}\tdeps={}\tsymbols={}", pkg.name, pkg.count, symbols_label(&pkg.symbols)));
    }
    for dep in &r.top_dependents {
        lines.push(format!("dep\t{}\tsymbols={}", rel(&dep.file), symbols_label(&dep.symbols)));
    }
    if o.include_tests {
        for t in &r.top_tests {
            let cols = [
                "test".to_string(),
                format!("{}:{}", rel(&t.file), js_number(t.line + 1.0)),
                hop_label_agent(t.hops, t.evidence),
                trim(&format_via_agent(&t.via)).to_string(),
            ];
            lines.push(cols.into_iter().filter(|c| !c.is_empty()).collect::<Vec<_>>().join("\t"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hits_group_by_file_best_hop_first() {
        let hits = vec![
            json!({"file": "/r/b.test.ts", "line": 4, "hops": 2, "symbol": "h2"}),
            json!({"file": "/r/a.test.ts", "line": 9, "hops": -1, "symbol": "(referenced)"}),
            json!({"file": "/r/b.test.ts", "line": 1, "hops": 0, "symbol": "h1"}),
            json!({"file": "/r/c.test.ts", "line": 2, "hops": 0, "symbol": "x", "evidence": "file-candidate"}),
            json!({"file": "/r/B.test.ts", "line": 3, "hops": 0, "symbol": ""}),
        ];
        let g = group_test_hits_by_file(&hits);
        let files: Vec<&str> = g.iter().map(|t| t.file.as_str()).collect();
        assert_eq!(files, ["/r/b.test.ts", "/r/B.test.ts", "/r/a.test.ts", "/r/c.test.ts"]);
        assert_eq!(g[0].line, 1.0);
        assert_eq!(g[0].via, ["h1", "h2"]);
        assert!(g[2].via.is_empty());
    }

    #[test]
    fn labels_and_via_details() {
        let via: Vec<String> = ["a", "b", "c", "d", "e"].iter().map(|s| s.to_string()).collect();
        assert_eq!(format_via_agent(&via), "\tvia=a,b,c(+2)");
        assert_eq!(format_via_human(&via[..2]), ", via a, b");
        assert_eq!(format_via_human(&via), ", via a, b, c (+2 more)");
        assert_eq!(hop_label_human(1.0, false), "1 hop away");
        assert_eq!(hop_label_human(2.0, false), "2 hops away");
        assert_eq!(hop_label_human(0.0, true), "same-file candidate");
        assert_eq!(symbols_label(&via), "a,b,c(+2)");
    }

    #[test]
    fn files_sort_in_icu_punctuation_order() {
        // Node: "test_epb_seasonal.py".localeCompare("test_epb.py") < 0.
        assert_eq!(locale_compare("t/test_epb_seasonal.py", "t/test_epb.py"), Ordering::Less);
        assert_eq!(locale_compare("a-b", "a_b"), Ordering::Greater);
        assert_eq!(locale_compare("a$b", "a0b"), Ordering::Less);
        assert_eq!(locale_compare("a", "B"), Ordering::Less);
        assert_eq!(locale_compare("a)b", "a[b"), Ordering::Less);
        assert_eq!(locale_compare("a b", "a_b"), Ordering::Less);
    }

    #[test]
    fn package_buckets() {
        assert_eq!(package_bucket("/r", "/r/packages/api/src/x.ts"), "packages/api");
        assert_eq!(package_bucket("/r", "/r/src/x.ts"), "src");
        assert_eq!(package_bucket("/r", "/elsewhere/x.ts"), "elsewhere");
        assert_eq!(package_bucket("/r", "/r/"), "r");
    }
}
