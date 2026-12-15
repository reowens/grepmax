//! `rows.symbols`, `rows.project`, `rows.locate` and `rows.skeleton`
//! (`src/lib/daemon/rows-handler.ts`).

use super::*;
use crate::walk::node_path::is_sep;
use indexmap::IndexMap;
use std::collections::HashSet;

const MAX_PROJECT_ROWS: usize = 200_000;
const MAX_LOCATE_ROWS: i64 = 5000;
const LOCATE_COLUMNS: [&str; 11] = [
    "path",
    "start_line",
    "end_line",
    "role",
    "is_exported",
    "complexity",
    "defined_symbols",
    "referenced_symbols",
    "parent_symbol",
    "chunk_type",
    "id",
];

// ---------- rows.symbols ----------

pub async fn symbols(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    let path_prefix = match payload.get("pathPrefix") {
        None => None,
        some => Some(contained_prefix(&root, some)?),
    };
    let pattern = non_empty_str(payload.get("pattern"));
    let limit = clamp_int(payload.get("limit"), 20, 1, 10000) as usize;
    crate::daemon::control::idle::touch();
    let entries = run_symbols(ctx.store()?, path_prefix.as_deref(), pattern.as_deref(), limit).await?;
    Ok(json!({"ok": true, "entries": entries}))
}

pub async fn run_symbols(
    store: &Store,
    path_prefix: Option<&str>,
    pattern: Option<&str>,
    limit: usize,
) -> Result<Vec<Value>> {
    // LanceDB's `where` replaces the filter, so a path prefix drops the
    // `array_length` condition, exactly as the TypeScript chain does.
    let filter = match path_prefix {
        Some(p) => path_starts_with(&p.replace('\\', "/")),
        None => "array_length(defined_symbols) > 0".to_string(),
    };
    let fetch = if pattern.is_some() { 10000 } else { (limit * 50).max(2000) };
    let rows = select_rows(
        store,
        &["defined_symbols", "path", "start_line", "role", "is_exported"],
        Some(&filter),
        Some(fetch),
    )
    .await?;
    let lower = pattern.map(|p| p.to_lowercase());
    let mut map: IndexMap<String, (usize, String, f64, String, bool)> = IndexMap::new();
    for row in &rows {
        let path = str_or_empty(row.get("path"));
        let line = num_or_zero(row.get("start_line"));
        let role = str_or_empty(row.get("role"));
        let exported = truthy(row.get("is_exported"));
        for sym in str_list(row.get("defined_symbols")) {
            if let Some(p) = &lower {
                if !sym.to_lowercase().contains(p.as_str()) {
                    continue;
                }
            }
            match map.get_mut(&sym) {
                Some(e) => e.0 += 1,
                None => {
                    map.insert(sym, (1, path.clone(), line, role.clone(), exported));
                }
            }
        }
    }
    let mut list: Vec<(String, (usize, String, f64, String, bool))> = map.into_iter().collect();
    list.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| locale_compare(&a.0, &b.0)));
    Ok(list
        .into_iter()
        .take(limit)
        .map(|(symbol, (count, path, line, role, exported))| {
            json!({"symbol": symbol, "count": count, "path": path, "line": crate::search::num(line), "role": role, "exported": exported})
        })
        .collect())
}

// ---------- rows.project ----------

pub async fn project(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    crate::daemon::control::idle::touch();
    Ok(json!({"ok": true, "overview": run_project(ctx.store()?, &root).await?}))
}

/// `path.extname(p)`.
fn extname(p: &str) -> &str {
    let base = basename(p);
    match base.rfind('.') {
        Some(i) if i > 0 && base != ".." => &base[i..],
        _ => "",
    }
}

fn basename(p: &str) -> &str {
    p.trim_end_matches(is_sep).rsplit(is_sep).next().unwrap_or("")
}

pub async fn run_project(store: &Store, root: &str) -> Result<Value> {
    let prefix = with_slash(root);
    let filter = path_starts_with(&prefix);
    let scanned = select_rows(
        store,
        &["path", "role", "is_exported", "complexity", "defined_symbols", "referenced_symbols"],
        Some(&filter),
        Some(MAX_PROJECT_ROWS + 1),
    )
    .await?;
    let sampled = scanned.len() > MAX_PROJECT_ROWS;
    let rows = &scanned[..scanned.len().min(MAX_PROJECT_ROWS)];
    let total_chunks = if sampled { select_rows(store, &["path"], Some(&filter), None).await?.len() } else { rows.len() };

    let mut files: HashSet<String> = HashSet::new();
    let mut ext_counts: IndexMap<String, usize> = IndexMap::new();
    let mut dir_counts: IndexMap<String, (HashSet<String>, usize)> = IndexMap::new();
    let mut role_counts: IndexMap<String, usize> = IndexMap::new();
    let mut symbol_refs: IndexMap<String, usize> = IndexMap::new();
    let mut defined_in_project: HashSet<String> = HashSet::new();
    let mut entry_points: Vec<Value> = Vec::new();
    let mut seen_entry: HashSet<String> = HashSet::new();
    for r in rows {
        let p = str_or_empty(r.get("path"));
        let role = if truthy(r.get("role")) { str_or_empty(r.get("role")) } else { "IMPLEMENTATION".into() };
        let exported = truthy(r.get("is_exported"));
        let complexity = num_or_zero(r.get("complexity"));
        let defs = str_list(r.get("defined_symbols"));
        let refs = str_list(r.get("referenced_symbols"));
        files.insert(p.clone());
        let ext = extname(&p).to_lowercase();
        let ext = if ext.is_empty() { basename(&p).to_string() } else { ext };
        *ext_counts.entry(ext).or_insert(0) += 1;
        let rel = p.strip_prefix(prefix.as_str()).unwrap_or(&p);
        let parts: Vec<&str> = rel.split('/').collect();
        let dir = if parts.len() > 2 {
            format!("{}/", parts[..2].join("/"))
        } else if parts.len() > 1 {
            format!("{}/", parts[0])
        } else {
            "(root)".into()
        };
        let dc = dir_counts.entry(dir).or_insert_with(|| (HashSet::new(), 0));
        dc.0.insert(p.clone());
        dc.1 += 1;
        *role_counts.entry(role.clone()).or_insert(0) += 1;
        defined_in_project.extend(defs.iter().cloned());
        for r in refs {
            *symbol_refs.entry(r).or_insert(0) += 1;
        }
        if exported && role == "ORCHESTRATION" && complexity >= 5.0 && !defs.is_empty() {
            let key = format!("{}:{p}", defs[0]);
            if seen_entry.insert(key) {
                entry_points.push(json!({"symbol": defs[0], "path": rel}));
            }
        }
    }
    let sorted = |m: IndexMap<String, usize>| {
        let mut v: Vec<(String, usize)> = m.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    };
    let ext_entries: Vec<Value> = sorted(ext_counts).into_iter().take(8).map(|(k, n)| json!([k, n])).collect();
    let mut dirs: Vec<(String, (HashSet<String>, usize))> = dir_counts.into_iter().collect();
    dirs.sort_by(|a, b| b.1.1.cmp(&a.1.1));
    let dir_entries: Vec<Value> = dirs
        .into_iter()
        .take(12)
        .map(|(d, (f, c))| json!([d, {"files": f.len(), "chunks": c}]))
        .collect();
    let role_entries: Vec<Value> = sorted(role_counts).into_iter().map(|(k, n)| json!([k, n])).collect();
    let top_symbols: Vec<Value> = sorted(symbol_refs)
        .into_iter()
        .filter(|(s, _)| defined_in_project.contains(s) && !builtins::is_builtin_callee(s))
        .take(8)
        .map(|(k, n)| json!([k, n]))
        .collect();
    entry_points.truncate(10);
    Ok(json!({
        "sampled": sampled,
        "totalChunks": total_chunks,
        "chunks": rows.len(),
        "files": files.len(),
        "extEntries": ext_entries,
        "dirEntries": dir_entries,
        "roleEntries": role_entries,
        "topSymbols": top_symbols,
        "entryPoints": entry_points,
    }))
}

// ---------- rows.locate ----------

enum Match {
    Defined(String),
    Referenced(String),
    Path(String),
    ContentLike(String),
}

fn match_condition(m: &Match) -> String {
    match m {
        Match::Defined(s) => format!("array_contains(defined_symbols, '{}')", escape_sql(s)),
        Match::Referenced(s) => format!("array_contains(referenced_symbols, '{}')", escape_sql(s)),
        Match::Path(p) => format!("path = '{}'", escape_sql(p)),
        Match::ContentLike(v) => format!("content LIKE '%{}%'", escape_sql(v)),
    }
}

/// `normalizeRow`.
fn normalize_row(row: &Row, select: &[String]) -> Row {
    let mut out = Map::new();
    for col in select {
        let v = row.get(col);
        let value = match col.as_str() {
            "defined_symbols" | "referenced_symbols" => Value::Array(to_arr(v)),
            "is_exported" => Value::Bool(truthy(v)),
            "start_line" | "end_line" | "complexity" => match v {
                None | Some(Value::Null) => json!(0),
                Some(x) => crate::search::num(num_or_zero(Some(x))),
            },
            _ => match v {
                None | Some(Value::Null) => json!(""),
                Some(x) => Value::String(js_to_string(x)),
            },
        };
        out.insert(col.clone(), value);
    }
    out
}

pub async fn locate(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    let scope = resolve_wire_scope(&root, payload.get("scope"))?;
    let select: Vec<String> = match payload.get("select") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(|c| c.as_str().filter(|c| LOCATE_COLUMNS.contains(c)).map(String::from))
            .collect(),
        _ => vec![],
    };
    if select.is_empty() {
        return Err(VerbError::new("invalid select"));
    }
    let raw = match payload.get("matches") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    };
    if raw.is_empty() {
        return Err(VerbError::new("missing matches"));
    }
    if raw.len() > 2000 {
        return Err(VerbError::new("too many matches"));
    }
    let mut matches = Vec::new();
    for m in &raw {
        let kind = m.get("kind").and_then(|v| v.as_str());
        let field = |k: &str| m.get(k).and_then(|v| v.as_str()).map(String::from);
        matches.push(match (kind, field("symbol"), field("path"), field("value")) {
            (Some("definedSymbol"), Some(s), _, _) => Match::Defined(s),
            (Some("referencedSymbol"), Some(s), _, _) => Match::Referenced(s),
            (Some("path"), _, Some(p), _) => Match::Path(crate::paths::contained(&root, &p)?),
            (Some("contentLike"), _, _, Some(v)) => Match::ContentLike(v),
            _ => return Err(VerbError::new("invalid match")),
        });
    }
    let limit = match payload.get("limit") {
        None => MAX_LOCATE_ROWS,
        some => clamp_int(some, 10, 1, MAX_LOCATE_ROWS),
    } as usize;
    let scoped = payload.get("scoped") != Some(&Value::Bool(false));
    let path_scope = scope_where(&scope, None);
    let cols: Vec<&str> = select.iter().map(String::as_str).collect();
    crate::daemon::control::idle::touch();
    let mut results = Vec::new();
    for m in &matches {
        let cond = match_condition(m);
        let filter = if scoped { format!("{cond} AND {path_scope}") } else { cond };
        let rows = select_rows(ctx.store()?, &cols, Some(&filter), Some(limit)).await?;
        results.push(Value::Array(rows.iter().take(limit).map(|r| Value::Object(normalize_row(r, &select))).collect()));
    }
    Ok(json!({"ok": true, "rows": results}))
}

// ---------- rows.skeleton ----------

/// `getStoredSkeleton`: the anchor row's `file_skeleton`, or null.
pub async fn stored_skeleton(store: &Store, file: &str) -> Option<String> {
    let filter = format!("path = '{}' AND is_anchor = true", escape_sql(file));
    let rows = select_rows(store, &["file_skeleton"], Some(&filter), Some(1)).await.ok()?;
    match rows.first().and_then(|r| r.get("file_skeleton")) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `findFileBySymbol`: full-text lookup, the first row that defines the
/// symbol, else the first row.
async fn find_file_by_symbol(store: &Store, symbol: &str, root: &str) -> Option<String> {
    use lancedb::index::scalar::FullTextSearchQuery;
    use lancedb::query::{QueryBase, Select};
    let q = store
        .table
        .query()
        .full_text_search(FullTextSearchQuery::new(symbol.to_string()))
        .select(Select::columns(&["path", "defined_symbols"]))
        .only_if(path_starts_with(&format!("{root}/")))
        .limit(10);
    let rows = json_rows(&collect(&q).await.ok()?);
    for r in &rows {
        if str_list(r.get("defined_symbols")).iter().any(|s| s == symbol) {
            return Some(js_to_string(r.get("path").unwrap_or(&Value::Null)));
        }
    }
    rows.first().map(|r| js_to_string(r.get("path").unwrap_or(&Value::Null)))
}

pub async fn skeleton(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    let target = match non_empty_str(payload.get("path")) {
        Some(p) => Some(crate::paths::contained(&root, &p)?),
        None => None,
    };
    let symbol = non_empty_str(payload.get("symbol"));
    if target.is_none() && symbol.is_none() {
        return Err(VerbError::new("missing path or symbol"));
    }
    crate::daemon::control::idle::touch();
    let mut file = target;
    // Both lookups are best-effort: a store with no table finds nothing.
    if file.is_none()
        && let (Some(s), Ok(store)) = (&symbol, ctx.store)
    {
        file = find_file_by_symbol(store, s, &root).await;
    }
    let Some(file) = file else {
        return Ok(json!({"ok": true, "path": null, "skeleton": null}));
    };
    let skeleton = match ctx.store {
        Ok(store) => stored_skeleton(store, &file).await,
        Err(_) => None,
    };
    Ok(json!({"ok": true, "path": file, "skeleton": skeleton}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extname_follows_node() {
        assert_eq!(extname("/a/b.TS"), ".TS");
        assert_eq!(extname("/a/.gitignore"), "");
        assert_eq!(extname("/a/Makefile"), "");
        assert_eq!(extname("/a/x.tar.gz"), ".gz");
        assert_eq!(basename("/a/Makefile"), "Makefile");
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn names_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(extname(r"C:\a.b\Makefile"), "");
            assert_eq!(basename(r"C:\a.b\Makefile"), "Makefile");
        });
    }
}
