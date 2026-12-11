//! `src/commands/related.ts`: files related to one file by the symbols they
//! share, with a fallback to files that mention its name.

use super::common::*;
use super::skeleton::existing_path;
use crate::cli::out::{js_number, log};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, resolve_root_or_exit};
use crate::cli::store_access::Failure;
use crate::walk::node_path;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};

/// Basenames too common to search file contents for.
const GENERIC_BASENAMES: &[&str] = &["index", "main", "mod", "init", "lib", "types", "util", "utils", "common", "shared"];

/// `p.startsWith(`${root}/`) ? p.slice(root.length + 1) : p`.
fn rel(p: &str, root: &str) -> String {
    match p.strip_prefix(root).and_then(|rest| rest.strip_prefix('/')) {
        Some(rest) => rest.to_string(),
        None => p.to_string(),
    }
}

/// `Math.min(Math.max(Number.parseInt(opts.limit || "10", 10), 1), 25)`;
/// NaN stays NaN.
fn parse_limit(raw: Option<&str>) -> f64 {
    let n = parse_int(raw.filter(|s| !s.is_empty()).unwrap_or("10"));
    if n.is_nan() { n } else { n.clamp(1.0, 25.0) }
}

/// `entries.slice(0, limit)`: a NaN limit keeps nothing.
fn take(list: Vec<(String, u64)>, limit: f64) -> Vec<(String, u64)> {
    let n = if limit.is_nan() { 0 } else { limit as usize };
    list.into_iter().take(n).collect()
}

/// `Array.from(counts).sort((a, b) => b[1] - a[1])`, stable.
fn by_count(counts: IndexMap<String, u64>) -> Vec<(String, u64)> {
    let mut list: Vec<(String, u64)> = counts.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list
}

/// `count > 1 ? "s" : ""`.
fn plural(count: u64) -> &'static str {
    if count > 1 { "s" } else { "" }
}

/// Count each row's path except the file's own.
fn count_paths(groups: &[Vec<Value>], own: &str) -> IndexMap<String, u64> {
    let mut counts = IndexMap::new();
    for row in groups.iter().flatten() {
        let p = path_of(row);
        if p != own {
            *counts.entry(p).or_insert(0) += 1;
        }
    }
    counts
}

/// `String(row.path || "")`.
fn path_of(row: &Value) -> String {
    match row.get("path") {
        Some(Value::String(s)) => s.clone(),
        Some(v) if crate::cli::footer::truthy(Some(v)) => s(Some(v)),
        _ => String::new(),
    }
}

/// The string members of a row's symbol list.
fn symbols(row: &Value, key: &str) -> Vec<String> {
    row.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default()
}

pub fn run(inv: &Invocation) -> i32 {
    let Some(root) = resolve_root_or_exit(opt_str(inv, "root")) else { return 1 };
    match related(inv, &root) {
        Ok(code) => code,
        Err(f) => report_failure("Related files failed:", &f),
    }
}

fn related(inv: &Invocation, root: &str) -> Result<i32, Failure> {
    let file = arg(inv, 0).unwrap_or_default();
    let agent = flag(inv, "agent");
    let limit = parse_limit(opt_str(inv, "limit"));

    let project_root = find_project_root(root);
    warn_stale_chunker(&project_root, agent)?;
    warn_stale_embedding(&project_root, agent)?;
    ensure_project_paths(&project_root);

    let abs_path = existing_path(&project_root, &file).unwrap_or_else(|| crate::paths::resolve(&project_root, &file));
    let scope = resolve_scope(&project_root, None, &opt_list(inv, "in"), &opt_list(inv, "exclude")).map_err(|e| Failure::Error(e.to_string()))?;

    // The file's own chunks, unscoped: a file named outright is never hidden
    // from itself by --in.
    let own = read_rows_unscoped(
        "related",
        &project_root,
        &scope,
        &["defined_symbols", "referenced_symbols"],
        json!([{"kind": "path", "path": abs_path}]),
        None,
    )?;
    let file_chunks = own.into_iter().next().unwrap_or_default();
    if file_chunks.is_empty() {
        log(&file_not_found_lines(&file, agent, Style { on: false }).join("\n"));
        return Ok(1);
    }

    let mut defined_here: IndexSet<String> = IndexSet::new();
    let mut referenced_here: IndexSet<String> = IndexSet::new();
    for chunk in &file_chunks {
        defined_here.extend(symbols(chunk, "defined_symbols"));
        referenced_here.extend(symbols(chunk, "referenced_symbols"));
    }

    let dep_matches: Vec<Value> = referenced_here
        .iter()
        .filter(|s| !defined_here.contains(*s))
        .map(|symbol| json!({"kind": "definedSymbol", "symbol": symbol}))
        .collect();
    let deps = read_rows("related", &project_root, &scope, &["path"], Value::Array(dep_matches), Some(3))?;
    let rev_matches: Vec<Value> = defined_here.iter().map(|symbol| json!({"kind": "referencedSymbol", "symbol": symbol})).collect();
    let revs = read_rows("related", &project_root, &scope, &["path"], Value::Array(rev_matches), Some(20))?;

    let top_deps = take(by_count(count_paths(&deps, &abs_path)), limit);
    let top_revs = take(by_count(count_paths(&revs, &abs_path)), limit);

    // With no shared symbols either way, files whose content names this
    // file's basename.
    let mut mentions: Vec<String> = vec![];
    let mut basename = String::new();
    let mut basename_rejected = false;
    if top_deps.is_empty() && top_revs.is_empty() {
        let ext = node_path::extname(&abs_path);
        basename = basename_without(node_path::basename(&abs_path), ext);
        if too_generic(&basename) {
            basename_rejected = true;
        } else {
            let rows = read_rows("related", &project_root, &scope, &["path"], json!([{"kind": "contentLike", "value": basename}]), None)?;
            let mut seen: IndexSet<String> = IndexSet::new();
            for row in rows.first().map(Vec::as_slice).unwrap_or_default() {
                let p = path_of(row);
                if p.is_empty() || p == abs_path || !seen.insert(p.clone()) {
                    continue;
                }
                mentions.push(p);
                if mentions.len() as f64 >= limit {
                    break;
                }
            }
        }
    }

    let none = top_deps.is_empty() && top_revs.is_empty();
    if agent {
        for (p, count) in &top_deps {
            log(&format!("dep: {}\t{count}", rel(p, &project_root)));
        }
        for (p, count) in &top_revs {
            log(&format!("rev: {}\t{count}", rel(p, &project_root)));
        }
        if none {
            if basename_rejected {
                log(&format!("(no semantic neighbors; basename '{basename}' too generic to fall back)"));
            } else if !mentions.is_empty() {
                log(&format!("(no semantic neighbors; showing {} files mentioning '{basename}')", mentions.len()));
                for p in &mentions {
                    log(&format!("imp: {}\t1", rel(p, &project_root)));
                }
            } else {
                log("(none)");
            }
        }
        return Ok(0);
    }

    log(&format!("Related files for {file}:\n"));
    let section = |title: &str, list: &[(String, u64)]| {
        if list.is_empty() {
            log(&format!("{title}: none found"));
            return;
        }
        let heading = if title == "Dependencies" { "Dependencies (files this imports/calls):" } else { "Dependents (files that call this):" };
        log(heading);
        for (p, count) in list {
            log(&format!("  {} ({} shared symbol{})", pad_end(&rel(p, &project_root), 40), js_number(*count as f64), plural(*count)));
        }
    };
    section("Dependencies", &top_deps);
    log("");
    section("Dependents", &top_revs);
    if none {
        log("");
        if basename_rejected {
            log(&format!("(basename '{basename}' too generic to fall back to mentions)"));
        } else if !mentions.is_empty() {
            log(&format!("Mentions of \"{basename}\" in other files:"));
            for p in &mentions {
                log(&format!("  {}", rel(p, &project_root)));
            }
        }
    }
    Ok(0)
}

/// A basename shorter than 4 UTF-16 units or in `GENERIC_BASENAMES`.
fn too_generic(basename: &str) -> bool {
    basename.encode_utf16().count() < 4 || GENERIC_BASENAMES.contains(&basename.to_lowercase().as_str())
}

/// `path.basename(p, ext)`: the suffix comes off when something is left.
fn basename_without(base: &str, ext: &str) -> String {
    match base.strip_suffix(ext) {
        Some(stem) if !ext.is_empty() && !stem.is_empty() => stem.to_string(),
        _ => base.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_clamps_and_keeps_nan() {
        assert_eq!(parse_limit(None), 10.0);
        assert_eq!(parse_limit(Some("")), 10.0);
        assert_eq!(parse_limit(Some("0")), 1.0);
        assert_eq!(parse_limit(Some("99")), 25.0);
        assert_eq!(parse_limit(Some("3x")), 3.0);
        assert!(parse_limit(Some("x")).is_nan());
        assert!(take(vec![("a".into(), 1)], f64::NAN).is_empty());
    }

    #[test]
    fn rel_needs_the_slash() {
        assert_eq!(rel("/r/src/a.ts", "/r"), "src/a.ts");
        assert_eq!(rel("/rx/a.ts", "/r"), "/rx/a.ts");
        assert_eq!(basename_without("math.test.ts", ".ts"), "math.test");
        assert_eq!(basename_without(".ts", ".ts"), ".ts");
        assert!(too_generic("app") && too_generic("Index") && too_generic("UTILS"));
        assert!(!too_generic("math") && !too_generic("README"));
    }

    #[test]
    fn ties_keep_first_seen_order() {
        let mut m = IndexMap::new();
        m.insert("b".to_string(), 1);
        m.insert("a".to_string(), 2);
        m.insert("c".to_string(), 1);
        let order: Vec<String> = by_count(m).into_iter().map(|(p, _)| p).collect();
        assert_eq!(order, ["a", "b", "c"]);
    }
}
