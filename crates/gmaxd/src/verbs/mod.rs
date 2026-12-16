//! The read verbs (`src/lib/daemon/read-verbs.ts` and the handlers it
//! registers): `rows.*` (`rows-handler.ts`), `vector.*` (`vector-handler.ts`)
//! and `graph.*` (`graph-handler.ts`). Each handler answers one JSON line with
//! the same shape as Node's; shared helpers live here.

pub mod builtins;
pub mod graph;
pub mod rows;
pub mod surprises;
pub mod vector;

use crate::paths;
use crate::store::{Store, collect};
use anyhow::Result;
use arrow_array::{
    Array, BooleanArray, FixedSizeListArray, Float32Array, Float64Array, Int32Array, Int64Array, LargeListArray,
    LargeStringArray, ListArray, RecordBatch, StringArray, StringViewArray, UInt32Array, UInt64Array,
};
use serde_json::{Map, Value, json};

pub type Row = Map<String, Value>;

/// `ReadVerbError` and the other errors a handler turns into `ok: false`.
#[derive(Debug)]
pub struct VerbError {
    pub message: String,
    pub hint: Option<String>,
}

impl VerbError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None }
    }
    pub fn hint(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { message: message.into(), hint: Some(hint.into()) }
    }
    pub fn response(&self) -> Value {
        match &self.hint {
            Some(h) => json!({"ok": false, "error": self.message, "hint": h}),
            None => json!({"ok": false, "error": self.message}),
        }
    }
}

impl From<paths::PathContainmentError> for VerbError {
    fn from(e: paths::PathContainmentError) -> Self {
        Self::new(e.to_string())
    }
}

impl From<anyhow::Error> for VerbError {
    fn from(e: anyhow::Error) -> Self {
        Self::new(format!("{e:#}"))
    }
}

impl From<lancedb::Error> for VerbError {
    fn from(e: lancedb::Error) -> Self {
        Self::new(e.to_string())
    }
}

pub type VerbResult = std::result::Result<Value, VerbError>;

pub struct Ctx<'a> {
    /// The served store, or why a paused daemon has none (what Node's
    /// read-only `VectorDB` throws for it).
    pub store: Result<&'a Store, &'a str>,
    /// The gmax home whose registry names the projects this daemon serves,
    /// read on each check (`listProjects()` minus `error`); `None` for the
    /// CLI's in-process read, which Node runs with no registry check.
    pub home: Option<&'a std::path::Path>,
}

impl Ctx<'_> {
    /// The store, or its absence as the verb's error.
    pub fn store(&self) -> Result<&Store, VerbError> {
        self.store.map_err(VerbError::new)
    }

    /// Whether `root` is a registered project whose status is not `error`.
    pub fn readable(&self, root: &str) -> Result<bool, VerbError> {
        if crate::walk::private::blocked(root) {
            return Ok(false);
        }
        let Some(home) = self.home else { return Ok(true) };
        let entries = crate::generation::registry::load_registry(home)?;
        Ok(entries.iter().any(|p| p.root == root && p.readable()))
    }
}

pub const VERB_NAMES: [&str; 17] = [
    "graph.audit",
    "graph.dead",
    "graph.dependents",
    "graph.neighbors",
    "graph.paths",
    "graph.peek",
    "graph.resolve",
    "graph.risk",
    "graph.subgraph",
    "graph.tests",
    "graph.trace",
    "rows.locate",
    "rows.project",
    "rows.skeleton",
    "rows.symbols",
    "vector.similar",
    "vector.surprises",
];

/// `getReadVerb(name)` and the verb's handler; `None` for a name no verb has.
pub async fn dispatch(ctx: &Ctx<'_>, name: &str, payload: &Row) -> Option<Value> {
    let result = match name {
        "rows.symbols" => rows::symbols(ctx, payload).await,
        "rows.project" => rows::project(ctx, payload).await,
        "rows.locate" => rows::locate(ctx, payload).await,
        "rows.skeleton" => rows::skeleton(ctx, payload).await,
        "vector.similar" => vector::similar(ctx, payload).await,
        "vector.surprises" => surprises::surprises(ctx, payload).await,
        n if n.starts_with("graph.") && VERB_NAMES.contains(&n) => {
            crate::daemon::control::idle::touch();
            graph::dispatch(ctx, n, payload).await
        }
        _ => return None,
    };
    Some(result.unwrap_or_else(|e| e.response()))
}

// ---------- payload helpers ----------

/// `assertReadableProject`.
pub fn assert_readable_project(ctx: &Ctx<'_>, v: Option<&Value>) -> Result<String, VerbError> {
    let root = match v {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => return Err(VerbError::new("missing projectRoot")),
    };
    if !ctx.readable(&root)? {
        return Err(VerbError::hint("project not registered", format!("run: gmax add {root}")));
    }
    Ok(root)
}

/// `clampInt(value, fallback, min, max)` from rows-handler.ts: numbers
/// truncate, anything else goes through `Number.parseInt(String(v), 10)`.
pub fn clamp_int(v: Option<&Value>, fallback: i64, min: i64, max: i64) -> i64 {
    let n: Option<f64> = match v {
        Some(Value::Number(n)) => n.as_f64().map(f64::trunc),
        None | Some(Value::Null) => parse_int(""),
        Some(Value::String(s)) => parse_int(s),
        Some(Value::Bool(b)) => parse_int(if *b { "true" } else { "false" }),
        Some(other) => parse_int(&js_to_string(other)),
    };
    match n {
        Some(n) if n.is_finite() => (n as i64).clamp(min, max),
        _ => fallback,
    }
}

/// `Number.parseInt(s, 10)`: leading whitespace, a sign, then digits.
pub fn parse_int(s: &str) -> Option<f64> {
    let t = s.trim_start();
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let v: f64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

/// `String(value)` for JSON values.
pub fn js_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => crate::search::num(n.as_f64().unwrap_or(f64::NAN)).to_string(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_to_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

pub fn non_empty_str(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

// ---------- SQL ----------

pub fn escape_sql(s: &str) -> String {
    s.replace('\'', "''")
}

pub fn path_starts_with(prefix: &str) -> String {
    format!("starts_with(path, '{}')", escape_sql(prefix))
}

pub fn with_slash(p: &str) -> String {
    if p.ends_with('/') { p.to_string() } else { format!("{p}/") }
}

/// `ResolvedScope`.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub path_prefix: String,
    pub in_prefixes: Vec<String>,
    pub exclude_prefixes: Vec<String>,
}

/// `buildScopeWhere(scope, condition)`.
pub fn scope_where(scope: &Scope, condition: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(c) = condition.filter(|c| !c.is_empty()) {
        parts.push(c.to_string());
    }
    parts.push(path_starts_with(&scope.path_prefix));
    for ex in &scope.exclude_prefixes {
        parts.push(format!("NOT {}", path_starts_with(ex)));
    }
    if !scope.in_prefixes.is_empty() {
        let ors: Vec<String> = scope.in_prefixes.iter().map(|p| path_starts_with(p)).collect();
        parts.push(format!("({})", ors.join(" OR ")));
    }
    parts.join(" AND ")
}

/// `containedPrefix` in rows-handler.ts: resolve, keep a trailing slash only
/// when the caller sent one.
pub fn contained_prefix(root: &str, prefix: Option<&Value>) -> Result<String, VerbError> {
    let Some(Value::String(p)) = prefix.filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) else {
        return Err(VerbError::new("invalid path prefix"));
    };
    let resolved = paths::contained(root, p)?;
    Ok(if p.ends_with('/') { format!("{}/", resolved.trim_end_matches('/')) } else { resolved })
}

/// `resolveWireScope`.
pub fn resolve_wire_scope(root: &str, wire: Option<&Value>) -> Result<Scope, VerbError> {
    let empty = Map::new();
    let raw = wire.and_then(|v| v.as_object()).unwrap_or(&empty);
    let list = |key: &str| -> Result<Vec<String>, VerbError> {
        match raw.get(key) {
            None | Some(Value::Null) => Ok(vec![]),
            Some(Value::Array(a)) => a.iter().map(|p| contained_prefix(root, Some(p))).collect(),
            Some(_) => Err(VerbError::new(format!("raw.{key}.map is not a function"))),
        }
    };
    Ok(Scope {
        path_prefix: match raw.get("pathPrefix") {
            None => with_slash(root),
            some => contained_prefix(root, some)?,
        },
        in_prefixes: list("inPrefixes")?,
        exclude_prefixes: list("excludePrefixes")?,
    })
}

// ---------- rows as LanceDB's JavaScript `toArray()` gives them ----------

fn cell(col: &dyn Array, i: usize) -> Value {
    if col.is_null(i) {
        return Value::Null;
    }
    let any = col.as_any();
    macro_rules! num_as {
        ($t:ty) => {
            if let Some(a) = any.downcast_ref::<$t>() {
                return crate::search::num(a.value(i) as f64);
            }
        };
    }
    if let Some(a) = any.downcast_ref::<StringArray>() {
        return Value::String(a.value(i).to_string());
    }
    if let Some(a) = any.downcast_ref::<LargeStringArray>() {
        return Value::String(a.value(i).to_string());
    }
    if let Some(a) = any.downcast_ref::<StringViewArray>() {
        return Value::String(a.value(i).to_string());
    }
    if let Some(a) = any.downcast_ref::<BooleanArray>() {
        return Value::Bool(a.value(i));
    }
    num_as!(Int32Array);
    num_as!(Int64Array);
    num_as!(UInt32Array);
    num_as!(UInt64Array);
    num_as!(Float32Array);
    num_as!(Float64Array);
    if let Some(a) = any.downcast_ref::<ListArray>() {
        let v = a.value(i);
        return Value::Array((0..v.len()).map(|j| cell(v.as_ref(), j)).collect());
    }
    if let Some(a) = any.downcast_ref::<LargeListArray>() {
        let v = a.value(i);
        return Value::Array((0..v.len()).map(|j| cell(v.as_ref(), j)).collect());
    }
    if let Some(a) = any.downcast_ref::<FixedSizeListArray>() {
        let v = a.value(i);
        return Value::Array((0..v.len()).map(|j| cell(v.as_ref(), j)).collect());
    }
    Value::Null
}

pub fn json_rows(batches: &[RecordBatch]) -> Vec<Row> {
    let mut out = Vec::new();
    let mut visibility = crate::walk::private::ReadVisibility::default();
    for b in batches {
        let Some(paths) = b.column_by_name("path") else { continue };
        let schema = b.schema();
        for i in 0..b.num_rows() {
            let path = cell(paths.as_ref(), i);
            if !path.as_str().is_some_and(|path| visibility.allows(path)) {
                continue;
            }
            let mut row = Map::new();
            for (f, col) in schema.fields().iter().zip(b.columns()) {
                row.insert(f.name().clone(), cell(col.as_ref(), i));
            }
            out.push(row);
        }
    }
    out
}

pub async fn select_rows(
    store: &Store,
    columns: &[&str],
    filter: Option<&str>,
    limit: Option<usize>,
) -> Result<Vec<Row>> {
    use lancedb::query::{QueryBase, Select};
    let added_path = !columns.contains(&"path");
    let mut projection = columns.to_vec();
    if added_path {
        projection.push("path");
    }
    let mut q = store.table.query().select(Select::columns(&projection));
    if let Some(w) = filter {
        q = q.only_if(w);
    }
    if let Some(n) = limit {
        q = q.limit(n);
    }
    let mut rows = json_rows(&collect(&q).await?);
    if added_path {
        for row in &mut rows {
            row.remove("path");
        }
    }
    Ok(rows)
}

/// `toArr(value)` for a JSON row cell.
pub fn to_arr(v: Option<&Value>) -> Vec<Value> {
    match v {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    }
}

pub fn str_list(v: Option<&Value>) -> Vec<String> {
    to_arr(v).into_iter().filter_map(|x| x.as_str().map(String::from)).collect()
}

/// JavaScript truthiness of a row cell.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `String(v || "")`.
pub fn str_or_empty(v: Option<&Value>) -> String {
    if truthy(v) { js_to_string(v.unwrap()) } else { String::new() }
}

/// `Number(v || 0)`.
pub fn num_or_zero(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        Some(Value::String(s)) if !s.is_empty() => s.trim().parse().unwrap_or(f64::NAN),
        _ => 0.0,
    }
}

// ---------- String.prototype.localeCompare ----------

/// ICU root collation order of the ASCII characters gmax's symbols use:
/// punctuation and symbols, then digits, then letters with lower case before
/// upper case at the tertiary level. Other characters sort after, by code
/// point.
const ASCII_ORDER: &str = "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789";

fn primary(c: char) -> u32 {
    if let Some(i) = ASCII_ORDER.find(c) {
        return i as u32;
    }
    if c.is_ascii_alphabetic() {
        return 100 + (c.to_ascii_lowercase() as u32 - 'a' as u32);
    }
    1000 + c as u32
}

pub fn locale_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<u32> = a.chars().map(primary).collect();
    let pb: Vec<u32> = b.chars().map(primary).collect();
    pa.cmp(&pb).then_with(|| {
        let ta: Vec<u8> = a.chars().map(|c| c.is_ascii_uppercase() as u8).collect();
        let tb: Vec<u8> = b.chars().map(|c| c.is_ascii_uppercase() as u8).collect();
        ta.cmp(&tb)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;

    #[test]
    fn locale_compare_matches_icu_for_identifiers() {
        let mut v = vec!["b", "B", "a", "_x", "A", "a1", "aa", "Ab", "a_b", "$y", "10", "9"];
        v.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(v, ["_x", "$y", "10", "9", "a", "A", "a_b", "a1", "aa", "Ab", "b", "B"]);
        assert_eq!(locale_compare("add", "add"), Equal);
        assert_eq!(locale_compare("Calc", "calc"), Greater);
    }

    #[test]
    fn clamp_int_follows_parse_int() {
        assert_eq!(clamp_int(Some(&json!(7.9)), 5, 1, 25), 7);
        assert_eq!(clamp_int(Some(&json!("12abc")), 5, 1, 25), 12);
        assert_eq!(clamp_int(None, 5, 1, 25), 5);
        assert_eq!(clamp_int(Some(&json!(100)), 5, 1, 25), 25);
        assert_eq!(clamp_int(Some(&json!("x")), 5, 1, 25), 5);
    }

    #[test]
    fn scope_where_joins_parts() {
        let s = Scope {
            path_prefix: "/r/".into(),
            in_prefixes: vec!["/r/a/".into(), "/r/b/".into()],
            exclude_prefixes: vec!["/r/x'/".into()],
        };
        assert_eq!(
            scope_where(&s, Some("c = 1")),
            "c = 1 AND starts_with(path, '/r/') AND NOT starts_with(path, '/r/x''/') AND (starts_with(path, '/r/a/') OR starts_with(path, '/r/b/'))"
        );
    }

    #[test]
    fn ordinary_rows_follow_current_source_exclusions() {
        let root = std::env::temp_dir().join(format!("gmax-visible-rows-{}", uuid::Uuid::new_v4()));
        let private = root.join("private");
        std::fs::create_dir_all(&private).unwrap();
        let public_file = root.join("public.ts");
        let private_file = private.join("missing.ts");
        let paths = StringArray::from(vec![public_file.to_str().unwrap(), private_file.to_str().unwrap()]);
        let content = StringArray::from(vec!["visible", "previously indexed private content"]);
        let batch = RecordBatch::try_from_iter([
            ("path", std::sync::Arc::new(paths) as arrow_array::ArrayRef),
            ("content", std::sync::Arc::new(content) as arrow_array::ArrayRef),
        ]).unwrap();
        assert_eq!(json_rows(std::slice::from_ref(&batch)).len(), 2);
        std::fs::write(private.join(crate::walk::private::MARKER), "").unwrap();
        let visible = json_rows(&[batch]);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0]["content"], json!("visible"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
