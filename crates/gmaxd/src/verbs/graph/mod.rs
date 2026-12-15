//! The `graph.*` read verbs (`src/lib/daemon/graph-handler.ts`).

pub mod builder;
pub mod impact;
pub mod work;

use super::builtins::is_builtin_callee;
use super::{Ctx, Row, Scope, VerbError, VerbResult, locale_compare, scope_where, str_list};
use crate::paths;
use builder::{Builder, Direction, arr, language_family_for_path, nodes_json, query, rn, rs};
use futures::StreamExt;
use impact::Families;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use work::Work;

const MAX_DEPTH: i64 = 3;
const AUDIT_ROW_LIMIT: usize = 500_000;
const MAX_AUDIT_TOP: i64 = 1000;
const DEAD_TOP_CALLERS: usize = 3;
const MAX_NEIGHBOR_HOPS: i64 = 5;
const MAX_PATH_HOPS: i64 = 10;
const MAX_SUBGRAPH_FILES: usize = 500;
pub(crate) const MAX_RISK_SYMBOLS: usize = 200;
const RISK_SYMBOL_CONCURRENCY: usize = 4;
const FOOTER_TIMEOUT_MS: u64 = 1500;

/// The graph handler's `clampInt`: numbers only, anything else the fallback.
fn clamp_int(v: Option<&Value>, min: i64, max: i64, fallback: i64) -> i64 {
    match v.and_then(Value::as_f64) {
        Some(n) if n.is_finite() => (n.trunc() as i64).clamp(min, max),
        _ => fallback,
    }
}

fn slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

fn require_string(payload: &Row, key: &str) -> Result<String, VerbError> {
    match payload.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(VerbError::new(format!("missing {key}"))),
    }
}

fn require_prefixes(root: &str, raw: Option<&Value>, key: &str) -> Result<Vec<String>, VerbError> {
    match raw {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|p| match p {
                Value::String(s) => Ok(slash(&paths::contained(root, s)?)),
                _ => Err(VerbError::new(format!("invalid {key}"))),
            })
            .collect(),
        Some(_) => Err(VerbError::new(format!("invalid {key}"))),
    }
}

struct Decoded {
    project_root: String,
    scope: Scope,
    scoped: bool,
}

impl Decoded {
    /// `queryRootFor`: the single `--in` prefix without its slash, or the root.
    fn query_root(&self) -> String {
        if self.scoped {
            self.scope.path_prefix.strip_suffix('/').unwrap_or(&self.scope.path_prefix).to_string()
        } else {
            self.project_root.clone()
        }
    }

    fn builder<'a>(&self, ctx: &Ctx<'a>) -> Result<Builder<'a>, VerbError> {
        Ok(Builder::new(ctx.store.map_err(VerbError::new)?, Some(&self.scope.path_prefix), &self.scope.exclude_prefixes))
    }
}

/// `decodeScopePayload`, with `scopeFromPrefixes`: a single `--in` collapses
/// into `pathPrefix`.
fn decode_scope(ctx: &Ctx<'_>, payload: &Row) -> Result<Decoded, VerbError> {
    let project_root = paths::resolve(&require_string(payload, "projectRoot")?, "");
    if !ctx.readable(&project_root)? {
        return Err(VerbError::new("project not registered"));
    }
    let in_prefixes = require_prefixes(&project_root, payload.get("inPrefixes"), "inPrefixes")?;
    let exclude_prefixes = require_prefixes(&project_root, payload.get("excludePrefixes"), "excludePrefixes")?;
    let scoped = !in_prefixes.is_empty();
    let scope = if in_prefixes.len() == 1 {
        Scope { path_prefix: in_prefixes[0].clone(), in_prefixes: vec![], exclude_prefixes }
    } else {
        Scope { path_prefix: slash(&project_root), in_prefixes, exclude_prefixes }
    };
    Ok(Decoded { project_root, scope, scoped })
}

fn require_symbols(payload: &Row) -> Result<Vec<String>, VerbError> {
    match payload.get("symbols") {
        Some(Value::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|s| s.as_str().map(String::from).ok_or_else(|| VerbError::new("invalid symbols")))
            .collect(),
        _ => Err(VerbError::new("missing symbols")),
    }
}

fn require_direction(payload: &Row) -> Result<Direction, VerbError> {
    match payload.get("direction") {
        None | Some(Value::Null) => Ok(Direction::Callees),
        Some(Value::String(s)) if s == "callers" => Ok(Direction::Callers),
        Some(Value::String(s)) if s == "callees" => Ok(Direction::Callees),
        _ => Err(VerbError::new("invalid direction")),
    }
}

fn require_contained_files(root: &str, raw: Option<&Value>) -> Result<Vec<String>, VerbError> {
    let Some(Value::Array(a)) = raw.filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) else {
        return Err(VerbError::new("missing files"));
    };
    a.iter()
        .map(|f| match f {
            Value::String(s) if !s.is_empty() => Ok(paths::contained(root, s)?),
            _ => Err(VerbError::new("invalid files")),
        })
        .collect()
}

/// `decodeSymbolFamilies`.
fn decode_families(v: Option<&Value>) -> Option<Families> {
    let Some(Value::Array(entries)) = v else { return None };
    let mut map = Families::new();
    for e in entries {
        let Some(pair) = e.as_array() else { continue };
        let Some(Value::String(sym)) = pair.first() else { continue };
        map.insert(sym.clone(), pair.get(1).and_then(Value::as_str).map(String::from));
    }
    Some(map)
}

fn hits_json(hits: &[impact::TestHit]) -> Value {
    Value::Array(hits.iter().map(impact::TestHit::to_json).collect())
}

/// The handler for a `graph.*` verb.
pub async fn dispatch(ctx: &Ctx<'_>, name: &str, payload: &Row) -> VerbResult {
    match name {
        "graph.resolve" => resolve(ctx, payload).await,
        "graph.tests" => tests(ctx, payload).await,
        "graph.dependents" => dependents(ctx, payload).await,
        "graph.trace" => trace(ctx, payload).await,
        "graph.peek" => peek(ctx, payload).await,
        "graph.dead" => dead(ctx, payload).await,
        "graph.neighbors" => neighbors(ctx, payload).await,
        "graph.paths" => paths_verb(ctx, payload).await,
        "graph.subgraph" => subgraph(ctx, payload).await,
        "graph.risk" => risk(ctx, payload).await,
        "graph.audit" => audit(ctx, payload).await,
        n => Err(VerbError::new(format!("unknown command: {n}"))),
    }
}

async fn resolve(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let target = require_string(payload, "target")?;
    // A symbol resolves to itself without the store, so a paused daemon
    // with no table still answers it.
    let r = match ctx.store {
        Err(_) if !impact::names_a_file(&target) => impact::Resolved::symbol(target),
        _ => impact::resolve_target_symbols(ctx.store()?, &target, &d.project_root).await?,
    };
    let families = r
        .families
        .map(|f| Value::Array(f.into_iter().map(|(s, fam)| json!([s, fam])).collect()))
        .unwrap_or(Value::Null);
    Ok(json!({"ok": true, "symbols": r.symbols, "resolvedAsFile": r.resolved_as_file, "symbolFamilies": families}))
}

async fn tests(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let symbols = require_symbols(payload)?;
    let depth = clamp_int(payload.get("depth"), 1, MAX_DEPTH, 1);
    let families = decode_families(payload.get("families"));
    let hits = impact::find_tests(
        ctx.store()?,
        &symbols,
        &d.query_root(),
        depth,
        &d.scope.exclude_prefixes,
        families.as_ref(),
    )
    .await?;
    Ok(json!({"ok": true, "hits": hits_json(&hits)}))
}

async fn dependents(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let exclude_paths: Option<HashSet<String>> = match payload.get("excludePaths") {
        Some(Value::Array(a)) => Some(a.iter().filter_map(|p| p.as_str().map(String::from)).collect()),
        _ => None,
    }
    .filter(|s: &HashSet<String>| !s.is_empty());
    let symbols = require_symbols(payload)?;
    let detailed = payload.get("detailed") == Some(&Value::Bool(true));
    let limit = match payload.get("limit") {
        Some(v @ Value::Number(_)) => clamp_int(Some(v), 1, 10_000, 10),
        _ => 10,
    } as usize;
    let families = decode_families(payload.get("families"));
    let hits = impact::find_dependents_detailed(
        ctx.store()?,
        &symbols,
        &d.query_root(),
        exclude_paths.as_ref(),
        limit,
        &d.scope.exclude_prefixes,
        families.as_ref(),
    )
    .await?;
    let list: Vec<Value> = hits.iter().map(|h| h.to_json(detailed)).collect();
    Ok(json!({"ok": true, "dependents": list}))
}

async fn trace(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let symbol = require_string(payload, "target")?;
    let hops = clamp_int(payload.get("hops"), 1, MAX_DEPTH, 1);
    let requested = payload.get("requestedDepth").and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0);
    let graph = d.builder(ctx)?.build_graph_multi_hop(&symbol, hops, Some(requested)).await?;
    Ok(json!({"ok": true, "graph": graph}))
}

async fn peek(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let symbol = require_string(payload, "target")?;
    let depth = clamp_int(payload.get("depth"), 1, MAX_DEPTH, 1);
    let include_tests = payload.get("includeTests") == Some(&Value::Bool(true));
    let defined_where =
        scope_where(&d.scope, Some(&format!("array_contains(defined_symbols, '{}')", super::escape_sql(&symbol))));
    let def_rows = query(ctx.store()?, &["path", "start_line"], &defined_where, Some(20)).await?;
    let def_chunks: Vec<Value> =
        def_rows.iter().map(|r| json!({"path": rs(r, "path"), "startLine": rn(r, "start_line")})).collect();
    let builder = d.builder(ctx)?;
    let graph = builder.build_graph(&symbol, None, None).await?;
    let meta_rows = query(ctx.store()?, &["is_exported", "start_line", "end_line"], &defined_where, Some(1)).await?;
    let meta = meta_rows
        .first()
        .map(|r| {
            json!({
                "isExported": super::truthy(r.get("is_exported")),
                "startLine": rn(r, "start_line"),
                "endLine": rn(r, "end_line"),
            })
        })
        .unwrap_or(Value::Null);
    let caller_graph = if depth > 1 { Some(builder.build_graph_multi_hop(&symbol, depth, None).await?) } else { None };
    let footer = if include_tests {
        let lookup = impact::find_tests(
            ctx.store()?,
            std::slice::from_ref(&symbol),
            &d.scope.path_prefix,
            1,
            &d.scope.exclude_prefixes,
            None,
        );
        match tokio::time::timeout(std::time::Duration::from_millis(FOOTER_TIMEOUT_MS), lookup).await {
            Ok(hits) => hits_json(&hits?),
            Err(_) => Value::Null,
        }
    } else {
        Value::Null
    };
    let mut out = Map::new();
    out.insert("defChunks".into(), Value::Array(def_chunks));
    out.insert(
        "graph".into(),
        json!({
            "center": graph.center.as_ref().map(builder::Node::to_json).unwrap_or(Value::Null),
            "callers": nodes_json(&graph.callers),
            "callees": nodes_json(&graph.callees),
        }),
    );
    out.insert("meta".into(), meta);
    out.insert("callerTree".into(), caller_graph.as_ref().map(|g| g["callerTree"].clone()).unwrap_or(Value::Null));
    out.insert("footerTests".into(), footer);
    if let Some(g) = &caller_graph {
        out.insert("callerWork".into(), g["work"].clone());
    }
    Ok(json!({"ok": true, "peek": out}))
}

async fn dead(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let symbol = require_string(payload, "target")?;
    let filter = scope_where(&d.scope, Some(&format!("array_contains(defined_symbols, '{}')", super::escape_sql(&symbol))));
    let rows = query(ctx.store()?, &["path", "start_line", "is_exported"], &filter, Some(1)).await?;
    let Some(def) = rows.first() else {
        return Ok(json!({"ok": true, "dead": {
            "found": false, "defPath": "", "defLine": 0, "isExported": false, "callerCount": 0, "topCallers": [],
        }}));
    };
    let def_path = rs(def, "path");
    let family = language_family_for_path(&def_path);
    let callers = d.builder(ctx)?.get_callers(&symbol, family.as_deref(), None, None).await?;
    let top: Vec<Value> =
        callers.iter().take(DEAD_TOP_CALLERS).map(|c| json!({"file": c.file, "line": c.line})).collect();
    Ok(json!({"ok": true, "dead": {
        "found": true,
        "defPath": def_path,
        "defLine": rn(def, "start_line"),
        "isExported": super::truthy(def.get("is_exported")),
        "callerCount": callers.len(),
        "topCallers": top,
    }}))
}

async fn neighbors(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let work = Work::default();
    let symbol = require_string(payload, "symbol")?;
    let direction = require_direction(payload)?;
    let max_hops = clamp_int(payload.get("maxHops"), 1, MAX_NEIGHBOR_HOPS, 2);
    let hits = d.builder(ctx)?.get_neighbors(&symbol, direction, max_hops, &work).await?;
    Ok(json!({"ok": true, "hits": hits, "work": work.snapshot()}))
}

async fn paths_verb(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let work = Work::path();
    let from = require_string(payload, "from")?;
    let to = require_string(payload, "to")?;
    let direction = require_direction(payload)?;
    let max_hops = clamp_int(payload.get("maxHops"), 1, MAX_PATH_HOPS, 6);
    let path = d.builder(ctx)?.find_paths(&from, &to, direction, max_hops, &work).await?;
    Ok(json!({"ok": true, "path": path, "work": work.snapshot()}))
}

async fn subgraph(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let files = require_contained_files(&d.project_root, payload.get("files"))?;
    let files: Vec<String> = files.into_iter().take(MAX_SUBGRAPH_FILES).collect();
    let sub = d.builder(ctx)?.subgraph_for_files(&files).await?;
    Ok(json!({"ok": true, "subgraph": sub}))
}

async fn risk(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let symbols = require_symbols(payload)?;
    let query_root = d.query_root();
    let builder = d.builder(ctx)?;
    let store = ctx.store()?;
    let (builder, query_root) = (&builder, &query_root);
    let facts: Vec<Value> = futures::stream::iter(symbols.into_iter().take(MAX_RISK_SYMBOLS))
        .map(|symbol| async move {
            let callers = builder.callers_of(&symbol, None).await.unwrap_or_default();
            let loc = builder.resolve_definition(&symbol, None, None).await.ok().flatten();
            let tests = impact::find_tests(store, std::slice::from_ref(&symbol), query_root, 1, &[], None)
                .await
                .unwrap_or_default();
            let (file, line) = loc.map(|l| (l.file, l.line)).unwrap_or((String::new(), json!(0)));
            json!({
                "symbol": symbol,
                "file": file,
                "line": line,
                "callerCount": callers.len(),
                "hasTests": tests.iter().any(|t| !t.evidence),
            })
        })
        .buffered(RISK_SYMBOL_CONCURRENCY)
        .collect()
        .await;
    Ok(json!({"ok": true, "facts": facts}))
}

// ---------- audit ----------

async fn audit(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let d = decode_scope(ctx, payload)?;
    let top = clamp_int(payload.get("top"), 1, MAX_AUDIT_TOP, 10) as usize;
    let rows = query(
        ctx.store()?,
        &["path", "start_line", "defined_symbols", "referenced_symbols", "type_referenced_symbols", "is_exported"],
        &scope_where(&d.scope, None),
        Some(AUDIT_ROW_LIMIT),
    )
    .await?;
    if rows.is_empty() {
        return Ok(json!({"ok": true, "audit": null}));
    }
    let audit_rows: Vec<AuditRow> = rows
        .iter()
        .map(|r| {
            let mut refs: IndexSet<String> = arr(r, "referenced_symbols").into_iter().collect();
            refs.extend(arr(r, "type_referenced_symbols"));
            AuditRow {
                path: rs(r, "path"),
                line: rn(r, "start_line"),
                exported: super::truthy(r.get("is_exported")),
                defined: str_list(r.get("defined_symbols")),
                referenced: refs.into_iter().collect(),
            }
        })
        .collect();
    Ok(json!({"ok": true, "audit": compute_audit(&audit_rows, &slash(&d.project_root), top)}))
}

struct AuditRow {
    path: String,
    line: Value,
    exported: bool,
    defined: Vec<String>,
    referenced: Vec<String>,
}

struct DefInfo {
    file: String,
    line: Value,
    exported: bool,
}

const MIN_GOD_NAME_LEN: usize = 3;

fn rel(p: &str, prefix: &str) -> String {
    p.strip_prefix(prefix).unwrap_or(p).to_string()
}

fn utf16_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `findFileCycles`: Tarjan's strongly connected components, iterative but
/// visiting in the recursive version's order.
fn find_file_cycles(deps: &IndexMap<String, IndexSet<String>>, prefix: &str, top: usize) -> Vec<Value> {
    let mut all: IndexSet<String> = IndexSet::new();
    for (file, targets) in deps {
        all.insert(file.clone());
        for t in targets {
            all.insert(t.clone());
        }
    }
    let mut order: Vec<&String> = all.iter().collect();
    order.sort_by(|a, b| utf16_cmp(a, b));

    let empty = IndexSet::new();
    let mut index_of: std::collections::HashMap<&str, usize> = Default::default();
    let mut lowlink: std::collections::HashMap<&str, usize> = Default::default();
    let mut stack: Vec<&str> = Vec::new();
    let mut on_stack: HashSet<&str> = HashSet::new();
    let mut components: Vec<Vec<&str>> = Vec::new();
    let mut next_index = 0;

    for start in order {
        if index_of.contains_key(start.as_str()) {
            continue;
        }
        // Each frame is a file and the position of its next dependency.
        index_of.insert(start, next_index);
        lowlink.insert(start, next_index);
        next_index += 1;
        stack.push(start);
        on_stack.insert(start);
        let mut frames: Vec<(&str, usize)> = vec![(start, 0)];
        while let Some(frame) = frames.last_mut() {
            let file = frame.0;
            if let Some(dep) = deps.get(file).unwrap_or(&empty).get_index(frame.1) {
                frame.1 += 1;
                let dep = dep.as_str();
                if !index_of.contains_key(dep) {
                    index_of.insert(dep, next_index);
                    lowlink.insert(dep, next_index);
                    next_index += 1;
                    stack.push(dep);
                    on_stack.insert(dep);
                    frames.push((dep, 0));
                } else if on_stack.contains(dep) {
                    let low = lowlink[file].min(index_of[dep]);
                    lowlink.insert(file, low);
                }
                continue;
            }
            frames.pop();
            if lowlink[file] == index_of[file] {
                let mut component = Vec::new();
                while let Some(dep) = stack.pop() {
                    on_stack.remove(dep);
                    component.push(dep);
                    if dep == file {
                        break;
                    }
                }
                if component.len() > 1 {
                    components.push(component);
                }
            }
            if let Some(&(parent, _)) = frames.last() {
                let low = lowlink[parent].min(lowlink[file]);
                lowlink.insert(parent, low);
            }
        }
    }

    let mut cycles: Vec<(Vec<String>, usize)> = components
        .iter()
        .map(|component| {
            let set: HashSet<&str> = component.iter().copied().collect();
            let edge_count = component
                .iter()
                .map(|f| deps.get(*f).map_or(0, |t| t.iter().filter(|d| set.contains(d.as_str())).count()))
                .sum();
            let mut files: Vec<String> = component.iter().map(|f| rel(f, prefix)).collect();
            files.sort_by(|a, b| utf16_cmp(a, b));
            (files, edge_count)
        })
        .collect();
    // ICU ignores the NUL separator Node joins with.
    cycles.sort_by(|a, b| {
        b.0.len().cmp(&a.0.len()).then(b.1.cmp(&a.1)).then_with(|| locale_compare(&a.0.concat(), &b.0.concat()))
    });
    cycles.into_iter().take(top).map(|(files, edge_count)| json!({"files": files, "edgeCount": edge_count})).collect()
}

/// `computeAudit`: god nodes, hub files, file cycles and dead candidates
/// from chunk rows.
fn compute_audit(rows: &[AuditRow], prefix: &str, top: usize) -> Value {
    let mut defs: IndexMap<String, DefInfo> = IndexMap::new();
    let mut def_files: IndexMap<String, IndexSet<String>> = IndexMap::new();
    let mut def_locations: IndexMap<String, IndexSet<String>> = IndexMap::new();
    let mut inbound_files: IndexMap<String, IndexSet<String>> = IndexMap::new();
    let mut inbound_total: IndexMap<String, usize> = IndexMap::new();
    let mut file_defs: IndexMap<String, IndexSet<String>> = IndexMap::new();
    let mut file_out_refs: IndexMap<String, IndexSet<String>> = IndexMap::new();
    let mut files: HashSet<String> = HashSet::new();

    for row in rows {
        let file = &row.path;
        files.insert(file.clone());
        for s in &row.defined {
            match defs.get_mut(s) {
                None => {
                    defs.insert(s.clone(), DefInfo { file: file.clone(), line: row.line.clone(), exported: row.exported });
                }
                Some(info) => info.exported |= row.exported,
            }
            def_files.entry(s.clone()).or_default().insert(file.clone());
            def_locations.entry(s.clone()).or_default().insert(format!("{file}:{}", super::js_to_string(&row.line)));
            file_defs.entry(file.clone()).or_default().insert(s.clone());
        }
        for s in &row.referenced {
            inbound_files.entry(s.clone()).or_default().insert(file.clone());
            *inbound_total.entry(s.clone()).or_default() += 1;
            file_out_refs.entry(file.clone()).or_default().insert(s.clone());
        }
    }
    let unique = |s: &str| def_locations.get(s).is_some_and(|l| l.len() == 1);

    let mut god: Vec<(Value, usize, usize)> = Vec::new();
    for (symbol, info) in &defs {
        if symbol.encode_utf16().count() < MIN_GOD_NAME_LEN || is_builtin_callee(symbol) || !unique(symbol) {
            continue;
        }
        let Some(ref_files) = inbound_files.get(symbol) else { continue };
        let external = ref_files.iter().filter(|f| **f != info.file).count();
        if external == 0 {
            continue;
        }
        let total = inbound_total.get(symbol).copied().unwrap_or(0);
        god.push((
            json!({
                "symbol": symbol,
                "file": rel(&info.file, prefix),
                "line": info.line,
                "inboundFiles": external,
                "totalRefs": total,
                "defFiles": def_files.get(symbol).map_or(1, IndexSet::len),
            }),
            external,
            total,
        ));
    }
    god.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

    let mut hubs: Vec<(Value, usize, usize)> = Vec::new();
    for (file, syms) in &file_defs {
        let mut dependents: HashSet<&String> = HashSet::new();
        for s in syms {
            if is_builtin_callee(s) || !unique(s) {
                continue;
            }
            if let Some(ref_files) = inbound_files.get(s) {
                dependents.extend(ref_files.iter().filter(|f| *f != file));
            }
        }
        let fan_out = file_out_refs
            .get(file)
            .map_or(0, |out| out.iter().filter(|s| defs.contains_key(*s) && !is_builtin_callee(s) && unique(s)).count());
        hubs.push((
            json!({"file": rel(file, prefix), "dependents": dependents.len(), "defines": syms.len(), "fanOut": fan_out}),
            dependents.len(),
            syms.len(),
        ));
    }
    hubs.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)));

    let mut file_deps: IndexMap<String, IndexSet<String>> = IndexMap::new();
    for (file, refs) in &file_out_refs {
        for s in refs {
            if is_builtin_callee(s) || !unique(s) {
                continue;
            }
            let Some(df) = def_files.get(s).filter(|d| d.len() == 1) else { continue };
            let dep = &df[0];
            if dep.is_empty() || dep == file {
                continue;
            }
            file_deps.entry(file.clone()).or_default().insert(dep.clone());
        }
    }
    let cycles = find_file_cycles(&file_deps, prefix, top);

    let mut dead: Vec<(String, String, Value)> = Vec::new();
    for (symbol, info) in &defs {
        if info.exported || !unique(symbol) || is_builtin_callee(symbol) {
            continue;
        }
        if inbound_total.get(symbol).copied().unwrap_or(0) > 0 {
            continue;
        }
        dead.push((symbol.clone(), rel(&info.file, prefix), info.line.clone()));
    }
    dead.sort_by(|a, b| {
        locale_compare(&a.1, &b.1).then_with(|| {
            let (x, y) = (a.2.as_f64().unwrap_or(0.0), b.2.as_f64().unwrap_or(0.0));
            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    let dead_total = dead.len();

    json!({
        "ambiguousSymbols": def_locations.values().filter(|l| l.len() > 1).count(),
        "scannedChunks": rows.len(),
        "scannedFiles": files.len(),
        "godNodes": god.into_iter().take(top).map(|g| g.0).collect::<Vec<_>>(),
        "hubFiles": hubs.into_iter().filter(|h| h.1 > 0).take(top).map(|h| h.0).collect::<Vec<_>>(),
        "fileCycles": cycles,
        "deadCandidates": dead.into_iter().take(top).map(|(s, f, l)| json!({"symbol": s, "file": f, "line": l})).collect::<Vec<_>>(),
        "deadTotal": dead_total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, line: i64, exported: bool, defined: &[&str], referenced: &[&str]) -> AuditRow {
        AuditRow {
            path: path.into(),
            line: json!(line),
            exported,
            defined: defined.iter().map(|s| s.to_string()).collect(),
            referenced: referenced.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn audit_finds_god_nodes_hubs_cycles_and_dead_code() {
        let rows = [
            row("/r/a.ts", 0, true, &["alpha"], &["beta"]),
            row("/r/b.ts", 0, true, &["beta"], &["alpha"]),
            row("/r/c.ts", 0, false, &["gamma", "unused"], &["alpha", "push"]),
            row("/r/d.ts", 3, false, &["dup"], &[]),
            row("/r/e.ts", 3, false, &["dup"], &[]),
        ];
        let a = compute_audit(&rows, "/r/", 10);
        assert_eq!(a["scannedChunks"], 5);
        assert_eq!(a["ambiguousSymbols"], 1);
        assert_eq!(a["godNodes"][0]["symbol"], "alpha");
        assert_eq!(a["godNodes"][0]["inboundFiles"], 2);
        assert_eq!(a["hubFiles"][0], json!({"file": "a.ts", "dependents": 2, "defines": 1, "fanOut": 1}));
        assert_eq!(a["fileCycles"], json!([{"files": ["a.ts", "b.ts"], "edgeCount": 2}]));
        assert_eq!(a["deadCandidates"], json!([{"symbol": "gamma", "file": "c.ts", "line": 0}, {"symbol": "unused", "file": "c.ts", "line": 0}]));
        assert_eq!(a["deadTotal"], 2);
    }

    #[test]
    fn cycles_follow_tarjan_order_on_a_chain() {
        let mut deps: IndexMap<String, IndexSet<String>> = IndexMap::new();
        for (f, t) in [("/r/a", "/r/b"), ("/r/b", "/r/c"), ("/r/c", "/r/a"), ("/r/c", "/r/d"), ("/r/d", "/r/e"), ("/r/e", "/r/d")] {
            deps.entry(f.into()).or_default().insert(t.into());
        }
        let c = find_file_cycles(&deps, "/r/", 10);
        assert_eq!(c, vec![json!({"files": ["a", "b", "c"], "edgeCount": 3}), json!({"files": ["d", "e"], "edgeCount": 2})]);
    }

    #[test]
    fn clamp_int_takes_numbers_only() {
        assert_eq!(clamp_int(Some(&json!("3")), 1, 3, 1), 1);
        assert_eq!(clamp_int(Some(&json!(2.7)), 1, 3, 1), 2);
        assert_eq!(clamp_int(Some(&json!(9)), 1, 3, 1), 3);
        assert_eq!(clamp_int(None, 1, 5, 2), 2);
    }
}
