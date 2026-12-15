//! `src/lib/graph/impact.ts`: target resolution, tests that reach a symbol
//! and the files that depend on it.

use super::builder::{Builder, arr, language_family_for_path, query, rs};
use crate::store::Store;
use crate::verbs::surprises::is_test_path;
use crate::verbs::{escape_sql, locale_compare};
use anyhow::Result;
use futures::future::BoxFuture;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// `SymbolFamilyMap`.
pub type Families = IndexMap<String, Option<String>>;

/// `TestHit`; `evidence` is `"file-candidate"` when set.
#[derive(Clone, Debug)]
pub struct TestHit {
    pub file: String,
    pub symbol: String,
    pub line: Value,
    pub hops: i64,
    pub evidence: bool,
}

impl TestHit {
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("file".into(), json!(self.file));
        m.insert("symbol".into(), json!(self.symbol));
        m.insert("line".into(), self.line.clone());
        m.insert("hops".into(), json!(self.hops));
        if self.evidence {
            m.insert("evidence".into(), json!("file-candidate"));
        }
        Value::Object(m)
    }
}

pub struct Resolved {
    pub symbols: Vec<String>,
    pub resolved_as_file: bool,
    pub families: Option<Families>,
}

impl Resolved {
    /// A target that is not a path: itself.
    pub fn symbol(target: String) -> Self {
        Resolved { symbols: vec![target], resolved_as_file: false, families: None }
    }
}

/// Whether `resolveTargetSymbols` reads `target` as a path.
pub fn names_a_file(target: &str) -> bool {
    target.contains('/') || (target.contains('.') && !target.contains(' '))
}

/// `resolveTargetSymbols`: a target that looks like a path becomes the
/// symbols its chunks define.
pub async fn resolve_target_symbols(store: &Store, target: &str, project_root: &str) -> Result<Resolved> {
    if names_a_file(target) {
        let abs = if target.starts_with('/') { target.to_string() } else { format!("{project_root}/{target}") };
        let chunks = query(store, &["defined_symbols"], &format!("path = '{}'", escape_sql(&abs)), None).await?;
        let mut symbols: IndexSet<String> = IndexSet::new();
        for c in &chunks {
            symbols.extend(arr(c, "defined_symbols"));
        }
        let family = language_family_for_path(&abs);
        let families = symbols.iter().map(|s| (s.clone(), family.clone())).collect();
        return Ok(Resolved { symbols: symbols.into_iter().collect(), resolved_as_file: true, families: Some(families) });
    }
    Ok(Resolved::symbol(target.to_string()))
}

fn family_matches_path(anchor: Option<&str>, file: &str) -> bool {
    match anchor {
        None => true,
        Some(a) => language_family_for_path(file).is_none_or(|f| f == a),
    }
}

fn path_scope(prefix: &str, exclude_prefixes: &[String]) -> String {
    let mut s = format!("starts_with(path, '{}')", escape_sql(prefix));
    for ex in exclude_prefixes {
        let ex = if ex.ends_with('/') { ex.clone() } else { format!("{ex}/") };
        s.push_str(&format!(" AND NOT starts_with(path, '{}')", escape_sql(&ex)));
    }
    s
}

fn slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

async fn resolve_symbol_families(
    store: &Store,
    symbols: &[String],
    project_root: &str,
    exclude_prefixes: &[String],
    seed: Option<&Families>,
) -> Result<Families> {
    let mut families: Families = seed.cloned().unwrap_or_default();
    let missing: Vec<&String> = symbols.iter().filter(|s| !families.contains_key(*s)).collect();
    if missing.is_empty() {
        return Ok(families);
    }
    let scope = path_scope(&slash(project_root), exclude_prefixes);
    for sym in missing {
        let rows = query(
            store,
            &["path"],
            &format!("array_contains(defined_symbols, '{}') AND {scope}", escape_sql(sym)),
            Some(25),
        )
        .await?;
        let file = rows.first().map(|r| rs(r, "path")).unwrap_or_default();
        families.insert(sym.clone(), if file.is_empty() { None } else { language_family_for_path(&file) });
    }
    Ok(families)
}

/// `expandFileSymbols`: a single symbol brings the other symbols its file
/// defines, at most 15 in all.
async fn expand_file_symbols(store: &Store, symbols: &[String], project_root: &str, exclude_prefixes: &[String]) -> Result<Vec<String>> {
    if symbols.len() != 1 {
        return Ok(symbols.to_vec());
    }
    let filter = format!(
        "array_contains(defined_symbols, '{}') AND {}",
        escape_sql(&symbols[0]),
        path_scope(&slash(project_root), exclude_prefixes)
    );
    let def_rows = query(store, &["path"], &filter, Some(1)).await?;
    let Some(def) = def_rows.first() else { return Ok(symbols.to_vec()) };
    let file = crate::verbs::js_to_string(def.get("path").unwrap_or(&Value::Null));
    let file_rows = query(store, &["defined_symbols"], &format!("path = '{}'", escape_sql(&file)), None).await?;
    let mut expanded: IndexSet<String> = symbols.iter().cloned().collect();
    for r in &file_rows {
        expanded.extend(arr(r, "defined_symbols"));
    }
    Ok(expanded.into_iter().take(15).collect())
}

/// `findTests`: test files that reach the symbols through callers, else the
/// test files that reference or mention them (`hops: -1`).
pub async fn find_tests(
    store: &Store,
    symbols: &[String],
    project_root: &str,
    depth: i64,
    exclude_prefixes: &[String],
    seed: Option<&Families>,
) -> Result<Vec<TestHit>> {
    let builder = Builder::new(store, Some(project_root), exclude_prefixes);
    let mut test_hits: IndexMap<String, TestHit> = IndexMap::new();
    let expanded = expand_file_symbols(store, symbols, project_root, exclude_prefixes).await?;
    let families = resolve_symbol_families(store, &expanded, project_root, exclude_prefixes, seed).await?;
    for symbol in &expanded {
        let mut candidates: IndexMap<String, TestHit> = IndexMap::new();
        let mut visited = HashSet::new();
        let family = families.get(symbol).cloned().flatten();
        walk_callers(&builder, symbol.clone(), &mut candidates, 0, depth, &mut visited, family).await?;
        for (key, mut hit) in candidates {
            if !symbols.contains(symbol) {
                hit.evidence = true;
            }
            let replace = match test_hits.get(&key) {
                None => true,
                Some(prev) => (prev.evidence && !hit.evidence) || (prev.evidence == hit.evidence && hit.hops < prev.hops),
            };
            if replace {
                test_hits.insert(key, hit);
            }
        }
    }
    if !test_hits.values().any(|h| !h.evidence) {
        let files = find_import_fallback_tests(store, symbols, project_root, exclude_prefixes, &families).await?;
        for file in files {
            test_hits.insert(
                format!("{file}:(referenced)"),
                TestHit { file, symbol: "(referenced)".into(), line: json!(0), hops: -1, evidence: false },
            );
        }
    }
    let mut out: Vec<TestHit> = test_hits.into_values().collect();
    out.sort_by(|a, b| a.evidence.cmp(&b.evidence).then(a.hops.cmp(&b.hops)).then_with(|| locale_compare(&a.file, &b.file)));
    Ok(out)
}

async fn find_import_fallback_tests(
    store: &Store,
    original: &[String],
    project_root: &str,
    exclude_prefixes: &[String],
    families: &Families,
) -> Result<IndexSet<String>> {
    let mut files: IndexSet<String> = IndexSet::new();
    let dependents = find_dependents_detailed(store, original, project_root, None, 50, exclude_prefixes, Some(families)).await?;
    for d in dependents {
        if is_test_path(&d.file) {
            files.insert(d.file);
        }
    }
    let scope = path_scope(&slash(project_root), exclude_prefixes);
    for sym in original {
        let family = families.get(sym).cloned().flatten();
        let rows =
            query(store, &["path"], &format!("content LIKE '%{}%' AND {scope}", escape_sql(sym)), Some(500)).await?;
        for row in rows.iter().take(500) {
            let p = rs(row, "path");
            if is_test_path(&p) && family_matches_path(family.as_deref(), &p) {
                files.insert(p);
            }
        }
    }
    Ok(files)
}

fn walk_callers<'a>(
    builder: &'a Builder<'a>,
    symbol: String,
    hits: &'a mut IndexMap<String, TestHit>,
    hop: i64,
    max_depth: i64,
    visited: &'a mut HashSet<String>,
    anchor: Option<String>,
) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        if !visited.insert(symbol.clone()) {
            return Ok(());
        }
        let callers = builder.get_callers(&symbol, anchor.as_deref(), None, None).await?;
        for caller in callers {
            if is_test_path(&caller.file) {
                let key = format!("{}:{}", caller.file, caller.symbol);
                hits.entry(key).or_insert_with(|| TestHit {
                    file: caller.file.clone(),
                    symbol: caller.symbol.clone(),
                    line: caller.line.clone(),
                    hops: hop,
                    evidence: false,
                });
            }
            if hop < max_depth - 1 {
                let family = language_family_for_path(&caller.file);
                walk_callers(builder, caller.symbol.clone(), hits, hop + 1, max_depth, visited, family).await?;
            }
        }
        Ok(())
    })
}

/// `DetailedDependentHit`.
pub struct Dependent {
    pub file: String,
    pub symbols: Vec<String>,
}

impl Dependent {
    pub fn to_json(&self, detailed: bool) -> Value {
        if detailed {
            json!({"file": self.file, "sharedSymbols": self.symbols.len(), "symbols": self.symbols})
        } else {
            json!({"file": self.file, "sharedSymbols": self.symbols.len()})
        }
    }
}

/// `findDependentsDetailed`. The path scope appends `/` to the root
/// unconditionally, as Node does.
pub async fn find_dependents_detailed(
    store: &Store,
    symbols: &[String],
    project_root: &str,
    exclude_paths: Option<&HashSet<String>>,
    limit: usize,
    exclude_prefixes: &[String],
    seed: Option<&Families>,
) -> Result<Vec<Dependent>> {
    let scope = path_scope(&format!("{project_root}/"), exclude_prefixes);
    let families = resolve_symbol_families(store, symbols, project_root, exclude_prefixes, seed).await?;
    let mut by_file: IndexMap<String, IndexSet<String>> = IndexMap::new();
    for sym in symbols {
        let family = families.get(sym).cloned().flatten();
        let e = escape_sql(sym);
        let rows = query(
            store,
            &["path"],
            &format!(
                "(array_contains(referenced_symbols, '{e}') OR array_contains(type_referenced_symbols, '{e}')) AND {scope}"
            ),
            Some(200),
        )
        .await?;
        for row in &rows {
            let p = rs(row, "path");
            if exclude_paths.is_some_and(|x| x.contains(&p)) || !family_matches_path(family.as_deref(), &p) {
                continue;
            }
            by_file.entry(p).or_default().insert(sym.clone());
        }
    }
    let mut entries: Vec<(String, IndexSet<String>)> = by_file.into_iter().collect();
    entries.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
    Ok(entries
        .into_iter()
        .take(limit)
        .map(|(file, set)| {
            let mut symbols: Vec<String> = set.into_iter().collect();
            symbols.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            Dependent { file, symbols }
        })
        .collect())
}
