//! `GraphBuilder` (`src/lib/graph/graph-builder.ts`) and the traversal
//! primitives it wires up (`src/lib/graph/graph-traversal.ts`).

use super::work::{C, Obs, Trace, Work, record, reasons};
use crate::search::num;
use crate::store::Store;
use crate::verbs::builtins::is_builtin_callee;
use crate::walk::node_path::is_sep;
use crate::verbs::{Row, escape_sql, js_to_string, json_rows, locale_compare, str_list, truthy};
use anyhow::Result;
use futures::future::BoxFuture;
use indexmap::{IndexMap, IndexSet};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::time::Duration;

const QUERY_TIMEOUT_MS: i64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Callers,
    Callees,
}

// ---------- languages ----------

/// `getLanguageByExtension` then `languageFamily`, first match in `LANGUAGES`
/// order (`src/lib/core/languages.ts`).
const EXT_FAMILIES: [(&str, &str); 33] = [
    (".ts", "js_ts"),
    (".tsx", "js_ts"),
    (".js", "js_ts"),
    (".jsx", "js_ts"),
    (".mjs", "js_ts"),
    (".cjs", "js_ts"),
    (".py", "python"),
    (".go", "go"),
    (".rs", "rust"),
    (".cpp", "c_cpp"),
    (".hpp", "c_cpp"),
    (".cc", "c_cpp"),
    (".cxx", "c_cpp"),
    (".c", "c_cpp"),
    (".h", "c_cpp"),
    (".java", "java"),
    (".cs", "c_sharp"),
    (".rb", "ruby"),
    (".php", "php"),
    (".swift", "swift"),
    (".kt", "kotlin"),
    (".kts", "kotlin"),
    (".scala", "scala"),
    (".sc", "scala"),
    (".lua", "lua"),
    (".json", "json"),
    (".md", "markdown"),
    (".mdx", "markdown"),
    (".yml", "yaml"),
    (".yaml", "yaml"),
    (".css", "css"),
    (".html", "html"),
    (".sh", "bash"),
];

/// Node's `path.extname`.
fn extname(p: &str) -> &str {
    let base = p.trim_end_matches(is_sep).rsplit(is_sep).next().unwrap_or("");
    match base.rfind('.') {
        Some(i) if i > 0 => &base[i..],
        _ => "",
    }
}

/// `languageFamilyForPath`: `None` when the extension is absent or unknown.
pub fn language_family_for_path(p: &str) -> Option<String> {
    let ext = extname(p).to_lowercase();
    if ext.is_empty() {
        return None;
    }
    EXT_FAMILIES.iter().find(|(e, _)| *e == ext).map(|(_, f)| f.to_string())
}

// ---------- row helpers ----------

/// `String(row[key] || "")`.
pub fn rs(row: &Row, key: &str) -> String {
    let v = row.get(key);
    if truthy(v) { js_to_string(v.unwrap()) } else { String::new() }
}

/// `Number(row[key] || 0)` kept as a JSON number.
pub fn rn(row: &Row, key: &str) -> Value {
    match row.get(key) {
        Some(Value::Number(n)) => num(n.as_f64().unwrap_or(0.0)),
        _ => json!(0),
    }
}

pub fn arr(row: &Row, key: &str) -> Vec<String> {
    str_list(row.get(key))
}

/// `(?<![\w.$])NAME\s*\(` against `content`; JavaScript's `\w` is ASCII.
fn bare_call(name: &str, content: &str) -> bool {
    let pattern = format!(r"(?<![A-Za-z0-9_.$]){}\s*\(", fancy_regex::escape(name));
    fancy_regex::Regex::new(&pattern).ok().and_then(|r| r.is_match(content).ok()).unwrap_or(false)
}

pub async fn query(store: &Store, columns: &[&str], filter: &str, limit: Option<usize>) -> Result<Vec<Row>> {
    use lancedb::query::{QueryBase, Select};
    let mut q = store.table.query().select(Select::columns(columns)).only_if(filter);
    if let Some(n) = limit {
        q = q.limit(n);
    }
    Ok(json_rows(&crate::store::collect(&q).await?))
}

// ---------- nodes ----------

/// `GraphNode`. Fields Node leaves `undefined` are omitted from the JSON.
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub symbol: String,
    pub file: String,
    pub line: Value,
    pub role: String,
    pub calls: Vec<String>,
    pub complexity: Option<Value>,
    pub edge_kind: Option<&'static str>,
    pub resolution: Option<&'static str>,
    pub confidence: Option<&'static str>,
    pub evidence: Option<Value>,
}

impl Node {
    fn stub(symbol: &str) -> Self {
        Self { symbol: symbol.into(), line: json!(0), ..Default::default() }
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("symbol".into(), json!(self.symbol));
        m.insert("file".into(), json!(self.file));
        m.insert("line".into(), self.line.clone());
        m.insert("role".into(), json!(self.role));
        m.insert("calls".into(), json!(self.calls));
        m.insert("calledBy".into(), json!([]));
        if let Some(c) = &self.complexity {
            m.insert("complexity".into(), c.clone());
        }
        if let Some(k) = self.edge_kind {
            m.insert("edgeKind".into(), json!(k));
        }
        if let Some(r) = self.resolution {
            m.insert("resolution".into(), json!(r));
        }
        if let Some(c) = self.confidence {
            m.insert("confidence".into(), json!(c));
        }
        if let Some(e) = &self.evidence {
            m.insert("evidence".into(), e.clone());
        }
        Value::Object(m)
    }

    fn edge_rank(&self) -> u8 {
        match self.edge_kind {
            Some("free") => 0,
            Some("member") => 1,
            Some("type") => 2,
            _ => 3,
        }
    }
}

pub fn nodes_json(nodes: &[Node]) -> Value {
    Value::Array(nodes.iter().map(Node::to_json).collect())
}

/// `chunkSpan`.
fn chunk_span(row: &Row) -> Value {
    let Some(Value::Number(start)) = row.get("start_line") else { return Value::Null };
    if !truthy(row.get("path")) {
        return Value::Null;
    }
    let end = match row.get("end_line") {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        _ => Value::Null,
    };
    json!({"file": rs(row, "path"), "startLine": Value::Number(start.clone()), "endLine": end})
}

/// `referenceColumns`.
fn reference_columns(row: &Row, symbol: &str) -> Value {
    let columns = ["referenced_symbols", "member_referenced_symbols", "type_referenced_symbols"];
    if columns.iter().any(|c| row.get(*c).is_none_or(Value::is_null)) {
        return Value::Null;
    }
    json!(columns.iter().filter(|c| arr(row, c).iter().any(|s| s == symbol)).collect::<Vec<_>>())
}

/// `edgeEvidence`.
fn edge_evidence(row: Option<&Row>, spelling: &str, target: Value, basis: &str) -> Value {
    json!({
        "referenceSpelling": spelling,
        "referenceColumns": row.map(|r| reference_columns(r, spelling)).unwrap_or(Value::Null),
        "sourceChunk": row.map(chunk_span).unwrap_or(Value::Null),
        "targetCandidate": target,
        "selectionBasis": basis,
        "callsite": null,
        "bindingResolved": false,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Center,
    Caller,
}

/// `mapRowToNode`.
fn map_row_to_node(row: &Row, target: &str, kind: Kind) -> Node {
    let defined = arr(row, "defined_symbols");
    let referenced = arr(row, "referenced_symbols");
    let symbol = if kind == Kind::Center {
        target.to_string()
    } else if let Some(d) = defined.first().filter(|d| !d.is_empty()) {
        d.clone()
    } else if truthy(row.get("parent_symbol")) {
        rs(row, "parent_symbol")
    } else {
        "unknown".into()
    };
    let (mut edge_kind, mut confidence) = (None, None);
    if kind == Kind::Caller {
        if arr(row, "member_referenced_symbols").iter().any(|s| s == target) {
            (edge_kind, confidence) = (Some("member"), Some("INFERRED"));
        } else if referenced.iter().any(|s| s == target) {
            (edge_kind, confidence) = (Some("free"), Some("EXTRACTED"));
        } else if arr(row, "type_referenced_symbols").iter().any(|s| s == target) {
            (edge_kind, confidence) = (Some("type"), Some("INFERRED"));
        }
    }
    let role = rs(row, "role");
    Node {
        symbol,
        file: rs(row, "path"),
        line: row.get("start_line").cloned().unwrap_or(Value::Null),
        role: if role.is_empty() { "IMPLEMENTATION".into() } else { role },
        calls: referenced,
        complexity: row.get("complexity").cloned(),
        edge_kind,
        resolution: None,
        confidence,
        evidence: None,
    }
}

/// `GraphDefinition`.
pub struct Definition {
    pub file: String,
    pub line: Value,
    pub family: Option<String>,
}

pub struct Graph1 {
    pub center: Option<Node>,
    pub callers: Vec<Node>,
    pub callees: Vec<Node>,
}

pub struct CallerTrace<'a> {
    pub collector: &'a Trace,
    pub target_candidate: Value,
}

pub struct Builder<'a> {
    store: &'a Store,
    path_prefix: Option<String>,
    exclude_prefixes: Vec<String>,
}

fn slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

impl<'a> Builder<'a> {
    pub fn new(store: &'a Store, path_prefix: Option<&str>, exclude_prefixes: &[String]) -> Self {
        Self {
            store,
            path_prefix: path_prefix.filter(|p| !p.is_empty()).map(slash),
            exclude_prefixes: exclude_prefixes.iter().map(|p| slash(p)).collect(),
        }
    }

    fn scope_where(&self, condition: &str) -> String {
        let mut out = condition.to_string();
        if let Some(p) = &self.path_prefix {
            out.push_str(&format!(" AND starts_with(path, '{}')", escape_sql(p)));
        }
        for ex in &self.exclude_prefixes {
            out.push_str(&format!(" AND NOT starts_with(path, '{}')", escape_sql(ex)));
        }
        out
    }

    /// `queryRows`: with a budget, every query reserves its row and query
    /// allowance first, and rows past the symbol-item allowance are cut.
    async fn query_rows(
        &self,
        columns: &[&str],
        filter: &str,
        limit: usize,
        work: Option<&Work>,
        adjacency: bool,
    ) -> Result<Vec<Row>> {
        let Some(work) = work else { return query(self.store, columns, filter, Some(limit)).await };
        if work.stopped() {
            return Ok(vec![]);
        }
        let row_limit = (limit as i64).min(work.remaining(C::FetchedRows)).max(0);
        if row_limit == 0 {
            work.partial("fetchedRows_limit");
            return Ok(vec![]);
        }
        if !work.take(C::Queries) {
            return Ok(vec![]);
        }
        let ms = QUERY_TIMEOUT_MS.min(work.remaining_ms()).max(1);
        let rows = match tokio::time::timeout(
            Duration::from_millis(ms as u64),
            query(self.store, columns, filter, Some(row_limit as usize)),
        )
        .await
        {
            Ok(Ok(rows)) => rows,
            Ok(Err(e)) if !format!("{e:#}").to_lowercase().contains("timed out") && !format!("{e:#}").to_lowercase().contains("timeout") => {
                return Err(e);
            }
            _ => {
                work.partial(if ms < work.remaining_ms() { "query_timeout" } else { "deadline" });
                return Ok(vec![]);
            }
        };
        work.add_fetched(rows.len() as i64);
        let n = rows.len() as i64;
        if adjacency && n >= row_limit {
            work.partial("adjacency_row_limit");
        }
        if row_limit < limit as i64 && n >= row_limit {
            work.partial("fetchedRows_limit");
        }
        if !work.active() {
            return Ok(vec![]);
        }
        let mut admitted = Vec::new();
        'rows: for row in rows {
            for column in ["defined_symbols", "referenced_symbols", "member_referenced_symbols", "type_referenced_symbols"] {
                let Some(Value::Array(values)) = row.get(column) else { continue };
                for _ in values {
                    if !work.take(C::SymbolItems) {
                        break 'rows;
                    }
                }
            }
            admitted.push(row);
        }
        Ok(admitted)
    }

    /// `getCallers`.
    pub async fn get_callers(
        &self,
        symbol: &str,
        anchor_family: Option<&str>,
        trace: Option<&CallerTrace<'_>>,
        work: Option<&Work>,
    ) -> Result<Vec<Node>> {
        let escaped = escape_sql(symbol);
        let mut columns = vec!["path", "start_line"];
        if trace.is_some() {
            columns.push("end_line");
        }
        columns.extend([
            "defined_symbols",
            "referenced_symbols",
            "member_referenced_symbols",
            "type_referenced_symbols",
            "role",
            "parent_symbol",
            "complexity",
        ]);
        let rows = self
            .query_rows(
                &columns,
                &self.scope_where(&format!(
                    "(array_contains(referenced_symbols, '{escaped}') OR array_contains(type_referenced_symbols, '{escaped}'))"
                )),
                100,
                work,
                true,
            )
            .await?;
        let guarded: Vec<&Row> = match anchor_family {
            None => rows.iter().collect(),
            Some(anchor) => rows
                .iter()
                .filter(|r| language_family_for_path(&rs(r, "path")).is_none_or(|f| f == anchor))
                .collect(),
        };
        let nodes: Vec<Node> = guarded
            .iter()
            .map(|row| {
                let mut node = map_row_to_node(row, symbol, Kind::Caller);
                if let Some(t) = trace {
                    node.evidence = Some(edge_evidence(
                        Some(row),
                        symbol,
                        t.target_candidate.clone(),
                        "caller_chunk_attribution",
                    ));
                }
                node
            })
            .collect();
        let node_count = nodes.len();
        let mut filtered: Vec<Node> = if is_builtin_callee(symbol) {
            nodes.into_iter().filter(|n| n.edge_kind != Some("member")).collect()
        } else {
            nodes
        };
        let n = rows.len() as i64;
        record(
            trace.map(|t| t.collector),
            "caller_rows",
            Obs {
                observed: n,
                retained: filtered.len() as i64,
                filtered_by_policy: n - filtered.len() as i64,
                limit: Some(100),
                limited: n >= 100,
                reasons: reasons(&[
                    (n >= 100, "query_limit_exhaustion_unknown"),
                    (guarded.len() < rows.len(), "language_family_filter"),
                    (filtered.len() < node_count, "builtin_member_suppression"),
                ]),
                omitted: Some((if n >= 100 { None } else { Some(0) }, 0)),
                ..Default::default()
            },
        );
        filtered.sort_by_key(Node::edge_rank);
        Ok(filtered)
    }

    /// `getCallees`.
    pub async fn get_callees(&self, symbol: &str, work: Option<&Work>) -> Result<Vec<String>> {
        let escaped = escape_sql(symbol);
        let rows = self
            .query_rows(
                &["path", "referenced_symbols", "member_referenced_symbols", "content"],
                &self.scope_where(&format!("array_contains(defined_symbols, '{escaped}')")),
                1,
                work,
                false,
            )
            .await?;
        let Some(record) = rows.first() else { return Ok(vec![]) };
        let member_names = arr(record, "member_referenced_symbols");
        let content = match record.get("content") {
            None | Some(Value::Null) => String::new(),
            Some(v) => js_to_string(v),
        };
        let mut local_definitions: Vec<String> = Vec::new();
        let mut local_unknown = false;
        if truthy(record.get("path")) && member_names.iter().any(|m| is_builtin_callee(m)) {
            let filter = self.scope_where(&format!("path = '{}'", escape_sql(&rs(record, "path"))));
            let local_rows = match work {
                Some(w) => self.query_rows(&["defined_symbols"], &filter, 100, Some(w), true).await?,
                None => query(self.store, &["defined_symbols"], &filter, None).await?,
            };
            local_unknown = work.is_some_and(|w| {
                local_rows.len() as i64 >= 100.min(w.limit(C::FetchedRows)) || w.stopped()
            });
            local_definitions = local_rows.iter().flat_map(|r| arr(r, "defined_symbols")).collect();
        }
        let members: HashSet<&String> = member_names.iter().collect();
        let local: HashSet<&String> = local_definitions.iter().collect();
        let mut out = Vec::new();
        for name in arr(record, "referenced_symbols") {
            if work.is_some_and(|w| !w.active()) {
                break;
            }
            if local_unknown || !is_builtin_callee(&name) || !members.contains(&name) || local.contains(&name) {
                out.push(name);
                continue;
            }
            if bare_call(&name, &content) {
                out.push(name);
            }
        }
        Ok(out)
    }

    /// `buildGraph`: the center definition, its callers and its callees.
    pub async fn build_graph(&self, symbol: &str, trace: Option<&Trace>, work: Option<&Work>) -> Result<Graph1> {
        let escaped = escape_sql(symbol);
        let mut columns = vec!["path", "start_line"];
        if trace.is_some() {
            columns.extend(["end_line", "type_referenced_symbols"]);
        }
        columns.extend([
            "defined_symbols",
            "referenced_symbols",
            "member_referenced_symbols",
            "content",
            "role",
            "parent_symbol",
            "complexity",
        ]);
        let defined_where = self.scope_where(&format!("array_contains(defined_symbols, '{escaped}')"));
        let center_rows = self.query_rows(&columns, &defined_where, 1, work, false).await?;
        let center_record = center_rows.first();
        let center = center_record.map(|r| map_row_to_node(r, symbol, Kind::Center));
        let center_span = center_record.map(chunk_span).unwrap_or(Value::Null);
        if let Some(t) = trace {
            t.set_center_selection(json!({
                "referenceSpelling": symbol,
                "targetCandidate": center_span,
                "selectionBasis": if center.is_some() {
                    "first_definition_match"
                } else if work.is_some_and(Work::stopped) {
                    "unknown"
                } else {
                    "no_candidate"
                },
            }));
            t.record(
                "center_candidates",
                Obs {
                    observed: center_rows.len() as i64,
                    retained: center.is_some() as i64,
                    limit: Some(1),
                    limited: !center_rows.is_empty(),
                    reasons: reasons(&[(center.is_some(), "first_match_exhaustion_unknown")]),
                    omitted: Some((if center.is_some() { None } else { Some(0) }, 0)),
                    ..Default::default()
                },
            );
        }

        let center_family = center.as_ref().and_then(|c| language_family_for_path(&c.file));
        let caller_trace = trace.map(|t| CallerTrace { collector: t, target_candidate: center_span.clone() });
        let callers = self.get_callers(symbol, center_family.as_deref(), caller_trace.as_ref(), work).await?;

        let all_calls = center.as_ref().map(|c| c.calls.clone()).unwrap_or_default();
        let callee_names: Vec<String> = all_calls.iter().take(15).cloned().collect();
        let center_file = center.as_ref().map(|c| c.file.clone()).unwrap_or_default();
        let member_names = center_record.map(|r| arr(r, "member_referenced_symbols")).unwrap_or_default();
        let content = center_record
            .and_then(|r| r.get("content"))
            .filter(|v| !v.is_null())
            .map(js_to_string)
            .unwrap_or_default();
        let mut callee_columns = vec!["path", "start_line"];
        if trace.is_some() {
            callee_columns.push("end_line");
        }
        callee_columns.extend(["defined_symbols", "referenced_symbols", "role", "parent_symbol", "complexity"]);
        let mut callees: Vec<Node> = Vec::new();
        for name in &callee_names {
            if work.is_some_and(Work::stopped) {
                break;
            }
            let filter = self.scope_where(&format!("array_contains(defined_symbols, '{}')", escape_sql(name)));
            let rows = self.query_rows(&callee_columns, &filter, 25, work, false).await?;
            if work.is_some_and(Work::stopped) {
                break;
            }
            let bare = bare_call(name, &content);
            let self_row = rows.iter().find(|r| rs(r, "path") == center_file);
            let receiver_unresolved =
                is_builtin_callee(name) && member_names.contains(name) && !bare && self_row.is_none();
            let retained = (!rows.is_empty() && !receiver_unresolved) as i64;
            let n = rows.len() as i64;
            record(
                trace,
                "callee_candidates",
                Obs {
                    observed: n,
                    retained,
                    filtered_by_policy: n - retained,
                    limit: Some(25),
                    limited: n >= 25,
                    reasons: reasons(&[
                        (n >= 25, "query_limit_exhaustion_unknown"),
                        (
                            n > retained,
                            if receiver_unresolved { "receiver_unresolved_policy" } else { "candidate_selection_policy" },
                        ),
                    ]),
                    omitted: Some((if n >= 25 { None } else { Some(0) }, 0)),
                    ..Default::default()
                },
            );
            if receiver_unresolved {
                let mut node = Node::stub(name);
                node.resolution = Some("ambiguous-member");
                node.confidence = Some("INFERRED");
                if trace.is_some() {
                    node.evidence = Some(edge_evidence(center_record, name, Value::Null, "receiver_unresolved"));
                }
                callees.push(node);
                continue;
            }
            if !rows.is_empty() {
                let family_row = center_family
                    .as_deref()
                    .and_then(|fam| rows.iter().find(|r| language_family_for_path(&rs(r, "path")).as_deref() == Some(fam)));
                let selected = self_row.or(family_row).unwrap_or(&rows[0]);
                let mut node = map_row_to_node(selected, name, Kind::Center);
                if trace.is_some() {
                    let basis = if self_row.is_some() {
                        "same_file"
                    } else if family_row.is_some() {
                        "same_language_family"
                    } else {
                        "first_candidate"
                    };
                    node.evidence = Some(edge_evidence(center_record, name, chunk_span(selected), basis));
                }
                callees.push(node);
            } else if !is_builtin_callee(name) {
                let mut node = Node::stub(name);
                if trace.is_some() {
                    node.evidence = Some(edge_evidence(center_record, name, Value::Null, "no_candidate"));
                }
                callees.push(node);
            }
        }
        let omitted = all_calls.len() as i64 - callee_names.len() as i64;
        record(
            trace,
            "callee_spellings",
            Obs {
                observed: all_calls.len() as i64,
                retained: callees.len() as i64,
                filtered_by_policy: callee_names.len() as i64 - callees.len() as i64,
                limit: Some(15),
                limited: omitted > 0,
                reasons: reasons(&[(omitted > 0, "spelling_limit"), (callee_names.len() > callees.len(), "builtin_suppression")]),
                omitted: Some((Some(omitted), omitted)),
                ..Default::default()
            },
        );
        Ok(Graph1 { center, callers, callees })
    }

    /// `getImporters`, always under a budget (only `buildGraphMultiHop` calls it).
    async fn get_importers(&self, symbol: &str, trace: Option<&Trace>, work: &Work) -> Result<Vec<String>> {
        let filter = self.scope_where(&format!("content LIKE '%import%{}%'", escape_sql(symbol)));
        let rows = self.query_rows(&["path"], &filter, 1000, Some(work), true).await?;
        let mut files: IndexSet<String> = IndexSet::new();
        let mut observed = 0i64;
        for row in &rows {
            observed += 1;
            files.insert(rs(row, "path"));
            if files.len() >= 100 {
                work.partial("adjacency_row_limit");
                break;
            }
        }
        let n = files.len() as i64;
        record(
            trace,
            "importer_files",
            Obs {
                observed: n,
                retained: n,
                duplicate_rows: Some(observed - n),
                limit: Some(100),
                limited: n >= 100,
                reasons: reasons(&[(n >= 100, "stream_limit_exhaustion_unknown"), (observed > n, "duplicate_file_policy")]),
                omitted: Some((if n >= 100 { None } else { Some(0) }, 0)),
                ..Default::default()
            },
        );
        Ok(files.into_iter().collect())
    }

    /// `buildGraphMultiHop`. `trace_depth` is `Some(requestedDepth)` when the
    /// caller passes trace options, which turns the trace collector on.
    pub async fn build_graph_multi_hop(&self, symbol: &str, depth: i64, trace_depth: Option<Option<f64>>) -> Result<Value> {
        let work = Work::default();
        let trace = trace_depth.map(|requested| Trace::new(requested, depth));
        let trace = trace.as_ref();
        let mut visited: HashSet<String> = HashSet::new();
        if work.take(C::VisitedNodes) {
            visited.insert(symbol.to_string());
        }
        work.take(C::Expansions);
        let graph = self.build_graph(symbol, trace, Some(&work)).await?;
        let importers = self.get_importers(symbol, trace, &work).await?;
        let center = match graph.center {
            Some(c) if work.take(C::ResultNodes) => Some(c),
            _ => None,
        };
        let callees: Vec<Node> = graph.callees.into_iter().filter(|_| work.take(C::ResultNodes)).collect();
        let queued = work.limit(C::QueuedNodes).max(0) as usize;
        let total = graph.callers.len();
        let initial: Vec<Node> = graph.callers.into_iter().take(queued).collect();
        if initial.len() < total {
            work.partial("queuedNodes_limit");
            let dropped = (total - initial.len()) as i64;
            record(
                trace,
                "caller_expansion",
                Obs {
                    observed: dropped,
                    retained: 0,
                    limit: Some(work.limit(C::QueuedNodes)),
                    limited: true,
                    status: Some("partial"),
                    reasons: vec!["queuedNodes_limit".into()],
                    omitted: Some((None, dropped)),
                    ..Default::default()
                },
            );
        }
        work.queue(initial.len() as i64);
        let mut expanded = visited.clone();
        let remaining = if center.is_some() { (depth - 1).max(0) } else { 0 };
        let caller_tree = self.expand_callers(initial, remaining, &mut visited, &work, trace, 0, &mut expanded).await?;
        if let Some(t) = trace {
            t.set_work(work.snapshot());
            if work.stopped() {
                for stage in ["center_candidates", "caller_rows", "callee_spellings", "callee_candidates", "importer_files"] {
                    t.record(
                        stage,
                        Obs {
                            status: Some("unknown"),
                            limited: true,
                            reasons: work.reasons(),
                            omitted: Some((None, 0)),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        let mut out = Map::new();
        out.insert("center".into(), center.as_ref().map(Node::to_json).unwrap_or(Value::Null));
        out.insert("callerTree".into(), Value::Array(caller_tree));
        out.insert("callees".into(), nodes_json(&callees));
        out.insert("importers".into(), json!(importers));
        out.insert("work".into(), work.snapshot());
        if let Some(t) = trace {
            out.insert("evidenceVersion".into(), json!(1));
            out.insert(
                "centerSelection".into(),
                t.center_selection().unwrap_or_else(
                    || json!({"referenceSpelling": symbol, "targetCandidate": null, "selectionBasis": "unknown"}),
                ),
            );
            out.insert("coverage".into(), t.coverage());
        }
        Ok(Value::Object(out))
    }

    /// `expandCallers`: the caller tree, depth-first, under the budget.
    #[allow(clippy::too_many_arguments)]
    fn expand_callers<'s>(
        &'s self,
        callers: Vec<Node>,
        remaining_depth: i64,
        visited: &'s mut HashSet<String>,
        work: &'s Work,
        trace: Option<&'s Trace>,
        pending: i64,
        expanded: &'s mut HashSet<String>,
    ) -> BoxFuture<'s, Result<Vec<Value>>> {
        Box::pin(async move {
            let mut trees: Vec<(Value, Vec<Value>)> = Vec::new();
            let count = callers.len();
            for (i, caller) in callers.into_iter().enumerate() {
                if !work.take(C::ExaminedEdges) {
                    break;
                }
                if !visited.contains(&caller.symbol) {
                    if !work.take(C::VisitedNodes) {
                        break;
                    }
                    visited.insert(caller.symbol.clone());
                }
                if !work.take(C::ResultNodes) {
                    break;
                }
                trees.push((caller.to_json(), vec![]));
                if expanded.contains(&caller.symbol) {
                    record(
                        trace,
                        "caller_expansion",
                        Obs { observed: 1, filtered_by_policy: 1, reasons: vec!["name_visited".into()], ..Default::default() },
                    );
                    continue;
                }
                if remaining_depth <= 0 {
                    work.partial("hop_limit");
                    record(
                        trace,
                        "caller_expansion",
                        Obs {
                            observed: 1,
                            filtered_by_policy: 1,
                            reasons: vec!["requested_depth_boundary".into()],
                            ..Default::default()
                        },
                    );
                    continue;
                }
                if work.stopped() || !work.take(C::Expansions) {
                    continue;
                }
                expanded.insert(caller.symbol.clone());
                record(
                    trace,
                    "caller_expansion",
                    Obs { observed: 1, retained: 1, limit: Some(work.limit(C::VisitedNodes)), ..Default::default() },
                );
                let caller_trace = trace.map(|t| CallerTrace {
                    collector: t,
                    target_candidate: caller.evidence.as_ref().map(|e| e["sourceChunk"].clone()).unwrap_or(Value::Null),
                });
                let upstream = self
                    .get_callers(
                        &caller.symbol,
                        language_family_for_path(&caller.file).as_deref(),
                        caller_trace.as_ref(),
                        Some(work),
                    )
                    .await?;
                let pending_siblings = pending + count as i64 - i as i64 - 1;
                let available = (work.limit(C::QueuedNodes) - pending_siblings).max(0) as usize;
                let total = upstream.len();
                let admitted: Vec<Node> = upstream.into_iter().take(available).collect();
                if admitted.len() < total {
                    work.partial("queuedNodes_limit");
                    let dropped = (total - admitted.len()) as i64;
                    record(
                        trace,
                        "caller_expansion",
                        Obs {
                            observed: dropped,
                            limit: Some(work.limit(C::QueuedNodes)),
                            limited: true,
                            status: Some("partial"),
                            reasons: vec!["queuedNodes_limit".into()],
                            omitted: Some((None, dropped)),
                            ..Default::default()
                        },
                    );
                }
                work.queue(pending_siblings + admitted.len() as i64);
                let sub = self
                    .expand_callers(admitted, remaining_depth - 1, visited, work, trace, pending_siblings, expanded)
                    .await?;
                if let Some(last) = trees.last_mut() {
                    last.1 = sub;
                }
            }
            if work.is_partial_budget_limit() {
                let missing = count as i64 - trees.len() as i64;
                record(
                    trace,
                    "caller_expansion",
                    Obs {
                        observed: missing,
                        limit: Some(work.limit(C::ResultNodes)),
                        limited: true,
                        status: Some("partial"),
                        reasons: work.reasons(),
                        omitted: Some((None, missing)),
                        ..Default::default()
                    },
                );
            }
            Ok(trees.into_iter().map(|(node, callers)| json!({"node": node, "callers": callers})).collect())
        })
    }

    // ---------- MCP graph primitives ----------

    /// `callersOf`: distinct caller symbols, anchored to the definition's family.
    pub async fn callers_of(&self, symbol: &str, work: Option<&Work>) -> Result<Vec<String>> {
        let def = self.resolve_definition(symbol, None, work).await?;
        let family = def.and_then(|d| d.family);
        let nodes = self.get_callers(symbol, family.as_deref(), None, work).await?;
        let mut out: Vec<String> = Vec::new();
        for n in nodes {
            if !n.symbol.is_empty() && n.symbol != "unknown" && !out.contains(&n.symbol) {
                out.push(n.symbol);
            }
        }
        Ok(out)
    }

    async fn neighbors(&self, direction: Direction, symbol: &str, work: &Work) -> Result<Vec<String>> {
        match direction {
            Direction::Callers => self.callers_of(symbol, Some(work)).await,
            Direction::Callees => self.get_callees(symbol, Some(work)).await,
        }
    }

    /// `walk` in graph-traversal.ts: breadth-first, the seed counting toward
    /// the visited ceiling.
    async fn walk(
        &self,
        start: &str,
        direction: Direction,
        max_hops: i64,
        work: &Work,
        target: Option<&str>,
    ) -> Result<(IndexMap<String, i64>, Option<Vec<String>>)> {
        let mut visited: IndexMap<String, i64> = IndexMap::new();
        let mut prev: IndexMap<String, String> = IndexMap::new();
        if !work.take(C::VisitedNodes) || !work.queue(1) {
            return Ok((visited, None));
        }
        visited.insert(start.to_string(), 0);
        if Some(start) == target {
            work.finish("target_found");
            return Ok((visited, Some(vec![start.to_string()])));
        }
        let mut frontier = vec![start.to_string()];
        let depth = max_hops.max(0);
        let mut hop = 1;
        while hop <= depth && !frontier.is_empty() {
            let mut next: Vec<String> = Vec::new();
            for i in 0..frontier.len() {
                if work.stopped() || !work.take(C::Expansions) {
                    return Ok((visited, None));
                }
                let node = frontier[i].clone();
                let neighbors = self.neighbors(direction, &node, work).await?;
                for nb in neighbors {
                    if !work.take(C::ExaminedEdges) {
                        return Ok((visited, None));
                    }
                    if visited.contains_key(&nb) {
                        continue;
                    }
                    if !work.queue((frontier.len() - i - 1 + next.len() + 1) as i64) || !work.take(C::VisitedNodes) {
                        return Ok((visited, None));
                    }
                    visited.insert(nb.clone(), hop);
                    prev.insert(nb.clone(), node.clone());
                    if Some(nb.as_str()) == target {
                        let mut path = vec![nb.clone()];
                        let mut cur = nb.clone();
                        while let Some(p) = prev.get(&cur) {
                            cur = p.clone();
                            path.push(cur.clone());
                        }
                        work.finish("target_found");
                        path.reverse();
                        return Ok((visited, Some(path)));
                    }
                    next.push(nb);
                }
            }
            frontier = next;
            hop += 1;
        }
        if !frontier.is_empty() {
            work.partial("hop_limit");
        }
        Ok((visited, None))
    }

    /// `getNeighbors`: `bfsNeighbors`, then each hit's definition, anchored to
    /// the origin's language family.
    pub async fn get_neighbors(&self, symbol: &str, direction: Direction, max_hops: i64, work: &Work) -> Result<Vec<Value>> {
        let (mut visited, _) = self.walk(symbol, direction, max_hops, work, None).await?;
        visited.shift_remove(symbol);
        let mut hits: Vec<(String, i64)> = Vec::new();
        for (s, h) in visited {
            if !work.take(C::ResultNodes) {
                break;
            }
            hits.push((s, h));
        }
        hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| locale_compare(&a.0, &b.0)));
        let origin = self.resolve_definition(symbol, None, Some(work)).await?;
        let anchor = origin.and_then(|o| language_family_for_path(&o.file));
        let mut out = Vec::new();
        for (s, hops) in hits {
            let loc = self.resolve_definition(&s, anchor.as_deref(), Some(work)).await?;
            if loc.is_none() && is_builtin_callee(&s) {
                continue;
            }
            let (file, line) = loc.map(|l| (l.file, l.line)).unwrap_or((String::new(), json!(0)));
            out.push(json!({"symbol": s, "hops": hops, "file": file, "line": line}));
        }
        Ok(out)
    }

    /// `findPaths` / `findPath`: the shortest path, or `None`.
    pub async fn find_paths(&self, from: &str, to: &str, direction: Direction, max_hops: i64, work: &Work) -> Result<Option<Vec<String>>> {
        let (_, path) = self.walk(from, direction, max_hops, work, Some(to)).await?;
        if let Some(p) = &path
            && !work.take_n(C::ResultNodes, p.len() as i64)
        {
            work.finish("budget_limit");
            return Ok(None);
        }
        Ok(path)
    }

    /// `resolveDefinition` (and `resolveLocation`, which keeps file and line).
    pub async fn resolve_definition(&self, symbol: &str, anchor: Option<&str>, work: Option<&Work>) -> Result<Option<Definition>> {
        let anchor = anchor.filter(|a| !a.is_empty());
        let rows = self
            .query_rows(
                &["path", "start_line", "is_exported"],
                &self.scope_where(&format!("array_contains(defined_symbols, '{}')", escape_sql(symbol))),
                if anchor.is_some() { 25 } else { 1 },
                work,
                false,
            )
            .await?;
        let Some(first) = rows.first() else { return Ok(None) };
        let r = anchor
            .and_then(|a| rows.iter().find(|row| language_family_for_path(&rs(row, "path")).as_deref() == Some(a)))
            .unwrap_or(first);
        let file = rs(r, "path");
        Ok(Some(Definition { family: language_family_for_path(&file), line: rn(r, "start_line"), file }))
    }

    /// `subgraphForFiles`.
    pub async fn subgraph_for_files(&self, files: &[String]) -> Result<Value> {
        if files.is_empty() {
            return Ok(json!({"files": [], "symbols": [], "internalEdges": [], "externalDeps": []}));
        }
        let or: Vec<String> = files.iter().map(|f| format!("path = '{}'", escape_sql(f))).collect();
        let rows = query(
            self.store,
            &["path", "defined_symbols", "referenced_symbols"],
            &self.scope_where(&format!("({})", or.join(" OR "))),
            Some(100_000),
        )
        .await?;
        Ok(build_file_subgraph(&rows))
    }
}

/// `buildFileSubgraph`.
fn build_file_subgraph(rows: &[Row]) -> Value {
    let mut files: IndexSet<String> = IndexSet::new();
    let mut symbols: IndexSet<String> = IndexSet::new();
    let mut refs_by_chunk: Vec<(String, Vec<String>)> = Vec::new();
    for row in rows {
        files.insert(rs(row, "path"));
        let defs = arr(row, "defined_symbols");
        for d in &defs {
            symbols.insert(d.clone());
        }
        let refs = arr(row, "referenced_symbols");
        if let Some(from) = defs.first().filter(|f| !f.is_empty())
            && !refs.is_empty()
        {
            refs_by_chunk.push((from.clone(), refs));
        }
    }
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut internal: Vec<(String, String)> = Vec::new();
    let mut external: IndexSet<String> = IndexSet::new();
    for (from, refs) in &refs_by_chunk {
        for to in refs {
            if symbols.contains(to) {
                if to == from {
                    continue;
                }
                if seen.insert((from.clone(), to.clone())) {
                    internal.push((from.clone(), to.clone()));
                }
            } else {
                external.insert(to.clone());
            }
        }
    }
    internal.sort_by(|a, b| locale_compare(&a.0, &b.0).then_with(|| locale_compare(&a.1, &b.1)));
    let sorted = |s: IndexSet<String>| {
        let mut v: Vec<String> = s.into_iter().collect();
        v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        v
    };
    json!({
        "files": sorted(files),
        "symbols": sorted(symbols),
        "internalEdges": internal.iter().map(|(f, t)| json!({"from": f, "to": t})).collect::<Vec<_>>(),
        "externalDeps": sorted(external),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_family_follows_extname() {
        assert_eq!(language_family_for_path("/r/a.tsx").as_deref(), Some("js_ts"));
        assert_eq!(language_family_for_path("/r/a.H").as_deref(), Some("c_cpp"));
        assert_eq!(language_family_for_path("/r/.bashrc"), None);
        assert_eq!(language_family_for_path("/r/Makefile"), None);
        assert_eq!(language_family_for_path("/r/a.txt"), None);
    }

    #[test]
    fn bare_call_ignores_member_and_word_prefixes() {
        assert!(bare_call("push", "x; push (1)"));
        assert!(!bare_call("push", "arr.push(1)"));
        assert!(!bare_call("push", "repush(1)"));
        assert!(!bare_call("push", "$push(1)"));
        assert!(bare_call("a.b", "a.b(1)"));
    }

    #[test]
    fn subgraph_keeps_internal_edges_and_external_deps() {
        let row = |p: &str, d: &[&str], r: &[&str]| -> Row {
            json!({"path": p, "defined_symbols": d, "referenced_symbols": r}).as_object().unwrap().clone()
        };
        let g = build_file_subgraph(&[
            row("/r/b.ts", &["run"], &["add", "log", "run"]),
            row("/r/a.ts", &["add"], &["Math"]),
            row("/r/a.ts", &["Calc"], &["add"]),
        ]);
        assert_eq!(g["files"], json!(["/r/a.ts", "/r/b.ts"]));
        assert_eq!(g["symbols"], json!(["Calc", "add", "run"]));
        assert_eq!(g["internalEdges"], json!([{"from": "Calc", "to": "add"}, {"from": "run", "to": "add"}]));
        assert_eq!(g["externalDeps"], json!(["Math", "log"]));
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn extname_on_windows() {
        crate::paths::as_windows(|| assert_eq!(extname(r"C:\a.b\Makefile"), ""));
    }
}
