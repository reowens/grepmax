//! `src/commands/extract.ts`: the full body of a symbol's definition.

use super::common::*;
use super::peek::{tests_footer_agent, tests_footer_human};
use crate::cli::out::{js_number, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use crate::verbs::Scope;
use indexmap::IndexMap;
use serde_json::{Value, json};

const CHUNK_COLUMNS: &[&str] = &["path", "start_line", "end_line", "role", "is_exported", "defined_symbols"];

struct ChunkMatch {
    path: String,
    start_line: f64,
    end_line: f64,
    role: String,
    exported: bool,
    first_symbol: Option<String>,
}

/// `ROLE_PRIORITY[role] || 0`.
fn role_priority(role: &str) -> i32 {
    match role {
        "ORCHESTRATION" => 3,
        "DEFINITION" => 2,
        "IMPLEMENTATION" => 1,
        _ => 0,
    }
}

/// `Number(v || 0)`.
fn num_or_zero(v: Option<&Value>) -> f64 {
    let n = num(v);
    if n.is_nan() { 0.0 } else { n }
}

/// `pickBestMatch(chunks, symbol)`: sorts in place, as Node's does, so the
/// rest of the list is the "Also defined in" order.
fn sort_best_first(chunks: &mut [ChunkMatch], symbol: &str) {
    chunks.sort_by(|a, b| {
        let a_first = a.first_symbol.as_deref() == Some(symbol);
        let b_first = b.first_symbol.as_deref() == Some(symbol);
        b_first.cmp(&a_first).then(role_priority(&b.role).cmp(&role_priority(&a.role)))
    });
}

/// `extractImportsFromContent(content)` from `import-extractor.ts`.
pub fn imports_from_content(content: &str) -> String {
    let mut import_lines: Vec<&str> = vec![];
    let mut in_multi_line = false;
    for line in content.split('\n') {
        let t = trim(line);
        if in_multi_line {
            import_lines.push(line);
            if t == ")" || t == ");" {
                in_multi_line = false;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') || t.starts_with('*') || t.starts_with("/*") {
            continue;
        }
        if t.starts_with("import ")
            || t.starts_with("from ")
            || (t.starts_with("const ") && t.contains("require("))
            || t.starts_with("require(")
            || t.starts_with("use ")
            || t.starts_with("using ")
            || t.starts_with("package ")
        {
            import_lines.push(line);
            if t.contains('(') && !t.contains(')') {
                in_multi_line = true;
            }
            continue;
        }
        break;
    }
    import_lines.join("\n")
}

/// `fetchTests(symbol, ...)`: `graph.tests` at depth 1, raced against the
/// footer budget.
fn fetch_tests(symbol: &str, project_root: &str, scope: &Scope) -> Result<Option<Vec<Value>>, Failure> {
    let (symbol, root, scope) = (symbol.to_string(), project_root.to_string(), scope.clone());
    with_footer_timeout(move || {
        let mut payload = serde_json::Map::new();
        payload.insert("symbols".into(), json!([symbol]));
        payload.insert("depth".into(), json!(1));
        let resp = call_graph_verb(&root, &scope, "graph.tests", payload)?;
        Ok(resp.get("hits").and_then(Value::as_array).cloned().unwrap_or_default())
    })
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match extract(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Extract failed:", &f),
    }
}

fn extract(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let symbol = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let imports = flag(inv, "imports");
    let tests_on = inv.opts.get("tests") != Some(&Value::Bool(false));
    let st = Style::stdout();

    let project_root = find_project_root(root);
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude"))
        .map_err(|e| Failure::Error(e.to_string()))?;

    let rows = read_rows(
        "extract",
        &project_root,
        &scope,
        CHUNK_COLUMNS,
        json!([{"kind": "definedSymbol", "symbol": symbol}]),
        Some(10),
    )?;
    let mut chunks: Vec<ChunkMatch> = rows
        .into_iter()
        .next()
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let raw = if crate::cli::footer::truthy(row.get("path")) { s(row.get("path")) } else { String::new() };
            let path = resolve_contained_file(&project_root, &raw)?;
            let role = row.get("role").filter(|r| crate::cli::footer::truthy(Some(r)));
            Some(ChunkMatch {
                path,
                start_line: num_or_zero(row.get("start_line")),
                end_line: num_or_zero(row.get("end_line")),
                role: role.map(|r| s(Some(r))).unwrap_or_else(|| "IMPLEMENTATION".into()),
                exported: crate::cli::footer::truthy(row.get("is_exported")),
                first_symbol: row
                    .get("defined_symbols")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .map(|v| s(Some(v))),
            })
        })
        .collect();

    if chunks.is_empty() {
        log(&symbol_not_found_lines(&symbol, agent, st).join("\n"));
        return Ok(1);
    }

    let mut by_lang: IndexMap<String, &ChunkMatch> = IndexMap::new();
    for c in &chunks {
        by_lang.entry(language_of(&c.path)).or_insert(c);
    }
    if by_lang.len() >= 2 {
        let mut lines = vec![format!("Symbol '{symbol}' is defined in multiple languages:")];
        for (lang, c) in &by_lang {
            lines.push(format!("  {} {}:{}", pad_end(lang, 6), rel(&c.path, &project_root), js_number(c.start_line + 1.0)));
        }
        lines.push(format!("Disambiguate with --root or pin to a path: gmax extract {symbol} --root <project-root>"));
        log(&lines.join("\n"));
        return Ok(1);
    }

    sort_best_first(&mut chunks, &symbol);
    let best = &chunks[0];
    let content = crate::walk::private::read_source(&best.path)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .map_err(|e| Failure::Error(node_fs_error(&e, "open", &best.path, None)))?;
    let all_lines: Vec<&str> = content.split('\n').collect();
    let start_line = best.start_line;
    let end_line = best.end_line.min(all_lines.len() as f64 - 1.0);
    let body: &[&str] = {
        let from = (start_line.max(0.0) as usize).min(all_lines.len());
        let to = ((end_line + 1.0).max(0.0) as usize).min(all_lines.len()).max(from);
        &all_lines[from..to]
    };
    let rel_path = rel(&best.path, &project_root);
    let span = format!("{}:{}-{}", rel_path, js_number(start_line + 1.0), js_number(end_line + 1.0));

    if agent {
        if imports {
            let imp = imports_from_content(&content);
            if !imp.is_empty() {
                log(&imp);
            }
        }
        log(&span);
        log(&body.join("\n"));
        if tests_on
            && let Some(tests) = fetch_tests(&symbol, &project_root, &scope)?
            && !tests.is_empty()
        {
            log("--- tests:");
            for line in tests_footer_agent(&tests, &project_root) {
                log(&line);
            }
        }
    } else {
        if imports {
            let imp = imports_from_content(&content);
            if !imp.is_empty() {
                log(&st.dim(&imp));
                log("");
            }
        }
        let exported = if best.exported { ", exported" } else { "" };
        log(&st.dim(&format!("// {span} [{}{exported}]", best.role)));
        let width = js_number(end_line + 1.0).len();
        for (i, line) in body.iter().enumerate() {
            let n = js_number(start_line + 1.0 + i as f64);
            log(&format!("{} {line}", st.dim(&format!("{n:>width$}│"))));
        }
    }

    let others: Vec<String> = chunks[1..]
        .iter()
        .take(3)
        .map(|c| format!("{}:{}", rel(&c.path, &project_root), js_number(c.start_line + 1.0)))
        .collect();
    if !others.is_empty() && !agent {
        log(&format!("\n{}", st.dim(&format!("Also defined in: {}", others.join(", ")))));
    }

    if !agent
        && tests_on
        && let Some(tests) = fetch_tests(&symbol, &project_root, &scope)?
        && !tests.is_empty()
    {
        for line in tests_footer_human(&tests, &project_root, st) {
            log(&line);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_stop_at_the_first_other_line() {
        let src = "// head\nimport a from \"a\";\nimport (\n  \"fmt\"\n)\nconst x = require(\"y\");\n\nfn main() {}\nimport late;";
        assert_eq!(imports_from_content(src), "import a from \"a\";\nimport (\n  \"fmt\"\n)\nconst x = require(\"y\");");
        assert_eq!(imports_from_content("fn main() {}\nimport a;"), "");
    }

    #[test]
    fn best_match_prefers_first_symbol_then_role() {
        let c = |p: &str, role: &str, first: &str| ChunkMatch {
            path: p.into(),
            start_line: 0.0,
            end_line: 0.0,
            role: role.into(),
            exported: false,
            first_symbol: Some(first.into()),
        };
        let mut v = vec![c("a", "ORCHESTRATION", "x"), c("b", "IMPLEMENTATION", "s"), c("c", "DEFINITION", "s"), c("d", "OTHER", "y")];
        sort_best_first(&mut v, "s");
        let order: Vec<&str> = v.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(order, ["c", "b", "a", "d"]);
    }
}
