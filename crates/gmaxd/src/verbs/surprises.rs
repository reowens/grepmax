//! `vector.surprises`: `analyzeSurprisingConnections`
//! (`src/lib/analysis/surprising-connections.ts`) and its handler.

use super::*;
use crate::rank::js_trim;
use crate::walk::node_path::{self, is_sep, sep};
use fancy_regex::Regex;
use indexmap::IndexMap;
use lancedb::query::{QueryBase, Select};
use std::collections::HashSet;
use std::sync::LazyLock;

const MAX_SURPRISE_ROWS: i64 = 100_000;
const MIN_CODE_CONTENT_LENGTH: usize = 80;
const HYDRATE_BATCH: usize = 200;
const SURPRISE_COLUMNS: [&str; 9] = [
    "id",
    "path",
    "start_line",
    "end_line",
    "defined_symbols",
    "referenced_symbols",
    "type_referenced_symbols",
    "role",
    "content",
];
const CONTENT_MIN_LEN_EXPR: &str = r"char_length(regexp_replace(content, '^[\s\x{FEFF}]+|[\s\x{FEFF}]+$', '', 'g'))";
const CONTENT_MAX_LEN_EXPR: &str =
    r"octet_length(regexp_replace(content, '^[\t\n\x0B\f\r ]+|[\t\n\x0B\f\r ]+$', '', 'g'))";
const CODE_EXTENSIONS: [&str; 21] = [
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".py", ".go", ".rs", ".java", ".cs", ".rb", ".kt", ".swift", ".scala",
    ".php", ".c", ".cc", ".cpp", ".h", ".hpp",
];
const GENERIC_SYMBOLS: [&str; 26] = [
    "constructor",
    "context",
    "data",
    "default",
    "fmt",
    "get",
    "height",
    "kind",
    "main",
    "new",
    "options",
    "rel",
    "relpath",
    "resolve",
    "root",
    "run",
    "set",
    "style",
    "styles",
    "toarray",
    "tostringarray",
    "type",
    "types",
    "value",
    "values",
    "width",
];

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
}
static TEST_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)(__tests__|tests?|specs?|benchmark)(/|$)"));
static TEST_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(test|spec)\.[cm]?[jt]sx?$"));
static NATIVE_TEST_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(^|/)[A-Za-z0-9_]+Tests?(/|$)"));
static NATIVE_TEST_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"Tests?\.(swift|kt|java)$"));
static GENERATED_DIR: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(^|/)(?:generated|__generated__|bindings|fixtures|__fixtures__)(/|$)"));
static GENERATED_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.generated\.[^.]+$"));
static GENERATED_GRAPHQL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)/[^/]*GraphQL/Sources/(?:Schema|Operations)/"));
static EVAL_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)src/eval[^/]*\.ts$"));
static EVAL_DIR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)(benchmarks?|experiments|scripts)(/|$)"));
static TYPE_LIKE: LazyLock<Regex> = LazyLock::new(|| re(r"(?m)^(export\s+)?(type|interface)\s+"));
static CONSTANT: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Z][A-Z0-9_]{2,}$"));
static CAMEL: LazyLock<Regex> = LazyLock::new(|| re(r"([a-z0-9])([A-Z])"));
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| re(r"[_-]+"));

fn m(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

#[derive(Clone, Debug)]
struct Chunk {
    id: String,
    path: String,
    rel_path: String,
    start_line: f64,
    end_line: f64,
    role: String,
    content: String,
    vector: Option<Vec<f32>>,
    defined: Vec<String>,
    referenced: Vec<String>,
    type_referenced: Vec<String>,
}

impl Chunk {
    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "path": self.path,
            "relPath": self.rel_path,
            "startLine": crate::search::num(self.start_line),
            "endLine": crate::search::num(self.end_line),
            "role": self.role,
            "content": self.content,
            "definedSymbols": self.defined,
            "referencedSymbols": self.referenced,
            "typeReferencedSymbols": self.type_referenced,
        })
    }
    fn key(&self) -> String {
        if self.id.is_empty() { format!("{}:{}", self.path, crate::search::num(self.start_line)) } else { self.id.clone() }
    }
}

#[derive(Clone)]
struct Pair {
    similarity: f64,
    distance: f64,
    source: Chunk,
    target: Chunk,
}

#[derive(Clone)]
struct Options {
    sample: usize,
    neighbors: usize,
    dir_depth: usize,
    min_similarity: f64,
    max_rows: usize,
    include_tests: bool,
    include_eval: bool,
    in_prefixes: Option<Vec<String>>,
    exclude: Option<Vec<String>>,
}

impl Options {
    fn json(&self) -> Value {
        json!({
            "sample": self.sample,
            "neighbors": self.neighbors,
            "dirDepth": self.dir_depth,
            "minSimilarity": crate::search::num(self.min_similarity),
            "maxRows": self.max_rows,
            "includeTests": self.include_tests,
            "includeEval": self.include_eval,
            "includeGenerated": false,
        })
        .as_object()
        .cloned()
        .map(|mut o| {
            if let Some(v) = &self.in_prefixes {
                o.insert("in".into(), json!(v));
            }
            if let Some(v) = &self.exclude {
                o.insert("exclude".into(), json!(v));
            }
            Value::Object(o)
        })
        .unwrap()
    }
}

/// `Number(x.toFixed(digits))`: rounds half away from zero on an exact tie,
/// where Rust's formatter rounds half to even.
pub fn to_fixed(x: f64, digits: usize) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let s = format!("{:.*}", digits, x);
    let exact = format!("{:.*}", digits + 30, x.abs());
    let tail = &exact[exact.len() - 30..];
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        let scale = 10f64.powi(digits as i32);
        let up = ((x.abs() * scale).floor() + 1.0) / scale;
        return if x < 0.0 { -up } else { up };
    }
    s.parse().unwrap_or(x)
}

fn stable_hash(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for unit in s.encode_utf16() {
        h ^= unit as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

fn is_code_path(p: &str) -> bool {
    let base = p.rsplit(is_sep).next().unwrap_or("");
    let ext = match base.rfind('.') {
        Some(i) if i > 0 => base[i..].to_lowercase(),
        _ => String::new(),
    };
    CODE_EXTENSIONS.contains(&ext.as_str())
}

pub fn is_test_path(p: &str) -> bool {
    m(&TEST_DIR, p) || m(&TEST_FILE, p) || m(&NATIVE_TEST_DIR, p) || m(&NATIVE_TEST_FILE, p)
}

fn is_generated_path(p: &str) -> bool {
    m(&GENERATED_DIR, p) || m(&GENERATED_FILE, p) || m(&GENERATED_GRAPHQL, p)
}

fn is_eval_path(p: &str) -> bool {
    m(&EVAL_FILE, p) || m(&EVAL_DIR, p)
}

/// Node's `path.dirname`.
fn dirname(p: &str) -> String {
    if crate::paths::windows() {
        return node_path::dirname(p);
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return if p.starts_with('/') { "/".into() } else { ".".into() };
    }
    match t.rfind('/') {
        None => ".".into(),
        Some(0) => "/".into(),
        Some(i) => t[..i].trim_end_matches('/').to_string(),
    }
}

fn directory_bucket(rel: &str, depth: usize) -> String {
    let dir = dirname(rel);
    if dir == "." {
        return ".".into();
    }
    let sep = sep();
    let joined = dir.split(sep).take(depth).collect::<Vec<_>>().join(sep.encode_utf8(&mut [0; 4]));
    if joined.is_empty() { ".".into() } else { joined }
}

fn primary_symbol(c: &Chunk) -> String {
    c.defined.iter().find(|s| !builtins::is_builtin_callee(s)).cloned().unwrap_or_default()
}

fn symbol_tokens(symbol: &str) -> HashSet<String> {
    let spaced = CAMEL.replace_all(symbol, "$1 $2");
    let spaced = SEPARATORS.replace_all(&spaced, " ").to_lowercase();
    spaced
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|t| utf16_len(t) > 1)
        .map(String::from)
        .collect()
}

fn exact_shared(a: &Chunk, b: &Chunk) -> Vec<String> {
    let left: HashSet<&String> = a.defined.iter().filter(|s| !builtins::is_builtin_callee(s)).collect();
    b.defined.iter().filter(|s| left.contains(s) && !builtins::is_builtin_callee(s)).cloned().collect()
}

fn symbol_shape(a: &Chunk, b: &Chunk) -> f64 {
    let left = symbol_tokens(&primary_symbol(a));
    let right = symbol_tokens(&primary_symbol(b));
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let overlap = left.iter().filter(|t| right.contains(*t)).count();
    let union = left.union(&right).count();
    if union == 0 { 0.0 } else { overlap as f64 / union as f64 }
}

fn line_count(c: &Chunk) -> f64 {
    (c.end_line - c.start_line + 1.0).max(1.0)
}

fn trimmed_len(s: &str) -> usize {
    utf16_len(js_trim(s))
}

fn is_tiny(c: &Chunk) -> bool {
    trimmed_len(&c.content) < 220 || line_count(c) <= 8.0
}

fn is_type_like(c: &Chunk) -> bool {
    m(&TYPE_LIKE, js_trim(&c.content))
}

fn is_constant_like(c: &Chunk) -> bool {
    !c.defined.is_empty() && c.defined.iter().all(|s| m(&CONSTANT, s) || s.ends_with("_RE"))
}

fn is_generic(symbol: &str) -> bool {
    let n: String = symbol.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
    n.len() <= 1 || GENERIC_SYMBOLS.contains(&n.as_str())
}

fn is_implementation(c: &Chunk) -> bool {
    if is_type_like(c) || is_constant_like(c) {
        return false;
    }
    trimmed_len(&c.content) >= 300 && line_count(c) >= 8.0
}

fn is_command_library(a: &Chunk, b: &Chunk) -> bool {
    (a.rel_path.starts_with("src/commands/") && b.rel_path.starts_with("src/lib/"))
        || (b.rel_path.starts_with("src/commands/") && a.rel_path.starts_with("src/lib/"))
}

/// `scorePair`: the parts as JSON and the unrounded-then-rounded score.
fn score_pair(p: &Pair, pair_count: usize) -> (Value, f64, Vec<String>) {
    let shared = exact_shared(&p.source, &p.target);
    let sp = primary_symbol(&p.source);
    let tp = primary_symbol(&p.target);
    let primary_match = !sp.is_empty() && sp == tp;
    let generic = (primary_match && is_generic(&sp)) || shared.iter().any(|s| is_generic(s));
    let shape = symbol_shape(&p.source, &p.target);
    let both_impl = is_implementation(&p.source) && is_implementation(&p.target);
    let any_impl = is_implementation(&p.source) || is_implementation(&p.target);
    let strong = !generic && (primary_match || !shared.is_empty() || shape >= 0.5);
    let s_tiny = is_tiny(&p.source);
    let t_tiny = is_tiny(&p.target);
    let s_tc = is_type_like(&p.source) || is_constant_like(&p.source);
    let t_tc = is_type_like(&p.target) || is_constant_like(&p.target);
    let wrapper = is_command_library(&p.source, &p.target);
    let mut reasons: Vec<String> = Vec::new();
    let mut add = |c: bool, r: &str| {
        if c && !reasons.iter().any(|x| x == r) {
            reasons.push(r.into());
        }
    };
    add(primary_match || !shared.is_empty(), "same-symbol");
    add(!primary_match && shape >= 0.5, "similar-symbol");
    add(both_impl, "implementation");
    add(pair_count > 1, "multi-pair");
    add(s_tiny || t_tiny, "tiny-helper");
    add(s_tc || t_tc, "type-constant");
    add(wrapper, "command-wrapper");
    add(generic, "generic-symbol");
    reasons.sort();
    let same_boost = if generic {
        0.0
    } else if primary_match {
        0.08
    } else if !shared.is_empty() {
        0.05
    } else {
        0.0
    };
    let shape_boost = if !primary_match && shared.is_empty() && shape >= 0.5 { (shape * 0.08).min(0.05) } else { 0.0 };
    let impl_boost = if both_impl {
        0.04
    } else if any_impl {
        0.015
    } else {
        0.0
    };
    let support = (((pair_count + 1) as f64).log2() * 0.018).min(0.06);
    let tiny_base: f64 = (if s_tiny { 0.06 } else { 0.0 }) + (if t_tiny { 0.06 } else { 0.0 });
    let tiny = if strong { (tiny_base / 2.0).min(0.04) } else { tiny_base.min(0.12) };
    let type_pen = ((if s_tc { 0.09f64 } else { 0.0 }) + (if t_tc { 0.09 } else { 0.0 })).min(0.18);
    let wrap_pen = if wrapper { 0.12 } else { 0.0 };
    let generic_pen = if generic { 0.08 } else { 0.0 };
    let score =
        p.similarity + same_boost + shape_boost + impl_boost + support - tiny - type_pen - wrap_pen - generic_pen;
    let f = |v: f64| crate::search::num(to_fixed(v, 3));
    let score_r = to_fixed(score, 3);
    (
        json!({
            "base": f(p.similarity),
            "sameSymbolBoost": f(same_boost),
            "symbolShapeBoost": f(shape_boost),
            "implementationBoost": f(impl_boost),
            "supportBoost": f(support),
            "tinyHelperPenalty": f(tiny),
            "typeConstantPenalty": f(type_pen),
            "wrapperPenalty": f(wrap_pen),
            "genericSymbolPenalty": f(generic_pen),
            "score": f(score),
            "reasons": reasons,
        }),
        score_r,
        reasons,
    )
}

fn to_chunk(raw: &Row, prefix: &str) -> Chunk {
    let path = str_or_empty(raw.get("path"));
    Chunk {
        id: str_or_empty(raw.get("id")),
        rel_path: path.strip_prefix(prefix).unwrap_or(&path).to_string(),
        path,
        start_line: num_or_zero(raw.get("start_line")),
        end_line: num_or_zero(raw.get("end_line")),
        role: str_or_empty(raw.get("role")),
        content: str_or_empty(raw.get("content")),
        vector: None,
        defined: str_list(raw.get("defined_symbols")),
        referenced: str_list(raw.get("referenced_symbols")),
        type_referenced: str_list(raw.get("type_referenced_symbols")),
    }
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let pos = (sorted.len() - 1) as f64 * q;
    let base = pos.floor() as usize;
    let rest = pos - base as f64;
    match sorted.get(base + 1) {
        Some(next) => sorted[base] + rest * (next - sorted[base]),
        None => sorted[base],
    }
}

fn stats(values: &[f64]) -> Value {
    let mut s = values.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = if s.is_empty() { 0.0 } else { s.iter().sum::<f64>() / s.len() as f64 };
    let f = |v: f64| crate::search::num(to_fixed(v, 3));
    json!({
        "min": f(s.first().copied().unwrap_or(0.0)),
        "p50": f(quantile(&s, 0.5)),
        "p90": f(quantile(&s, 0.9)),
        "max": f(s.last().copied().unwrap_or(0.0)),
        "mean": f(mean),
    })
}

fn file_edges(rows: &[Chunk]) -> HashSet<String> {
    let mut def_files: std::collections::HashMap<&str, IndexMap<&str, ()>> = Default::default();
    for r in rows {
        for s in &r.defined {
            def_files.entry(s).or_default().insert(&r.path, ());
        }
    }
    let mut edges = HashSet::new();
    for r in rows {
        let mut refs: IndexMap<&str, ()> = IndexMap::new();
        for s in r.referenced.iter().chain(r.type_referenced.iter()) {
            refs.insert(s, ());
        }
        for s in refs.keys() {
            if builtins::is_builtin_callee(s) {
                continue;
            }
            let Some(files) = def_files.get(s) else { continue };
            if files.len() != 1 {
                continue;
            }
            let target = *files.keys().next().unwrap();
            if target.is_empty() || target == r.path {
                continue;
            }
            edges.insert(format!("{}\0{target}", r.path));
        }
    }
    edges
}

struct Analysis {
    summary: Value,
    findings: Vec<(Value, f64)>,
}

async fn hydrate(store: &Store, filter: &str, ids: &[String], columns: &[&str]) -> Result<std::collections::HashMap<String, Row>> {
    let mut out = std::collections::HashMap::new();
    let mut cols = vec!["id"];
    cols.extend_from_slice(columns);
    for batch in ids.chunks(HYDRATE_BATCH) {
        let list = batch.iter().map(|id| format!("'{}'", escape_sql(id))).collect::<Vec<_>>().join(", ");
        let rows = select_rows(store, &cols, Some(&format!("({filter}) AND id IN ({list})")), Some(batch.len())).await?;
        for r in rows {
            out.insert(str_or_empty(r.get("id")), r);
        }
    }
    Ok(out)
}

fn has_code_content(content: &str) -> bool {
    trimmed_len(content) >= MIN_CODE_CONTENT_LENGTH
}

fn content_verdict(raw: &Row) -> Option<bool> {
    let min = raw.get("content_min_len").and_then(|v| v.as_f64());
    let max = raw.get("content_max_len").and_then(|v| v.as_f64());
    if min.is_some_and(|v| v >= MIN_CODE_CONTENT_LENGTH as f64) {
        return Some(true);
    }
    if max.is_some_and(|v| v < MIN_CODE_CONTENT_LENGTH as f64) {
        return Some(false);
    }
    None
}

/// `resolveScope({projectRoot, in, exclude})` with the project root as base.
fn resolve_scope(root: &str, ins: &[String], excludes: &[String]) -> Result<Scope, VerbError> {
    let split = |v: &[String]| -> Vec<String> {
        v.iter().flat_map(|s| s.split(',')).map(|s| js_trim(s).to_string()).filter(|s| !s.is_empty()).collect()
    };
    let join = |sub: &str| -> Result<String, VerbError> {
        let resolved = crate::paths::contained(root, &crate::paths::resolve(root, sub))?;
        Ok(with_slash(&resolved))
    };
    let all_in: Vec<String> = split(ins).iter().map(|s| join(s)).collect::<Result<_, _>>()?;
    let exclude: Vec<String> = split(excludes).iter().map(|s| join(s)).collect::<Result<_, _>>()?;
    if all_in.len() == 1 {
        return Ok(Scope { path_prefix: all_in[0].clone(), in_prefixes: vec![], exclude_prefixes: exclude });
    }
    Ok(Scope { path_prefix: with_slash(root), in_prefixes: all_in, exclude_prefixes: exclude })
}

async fn analyze(store: &Store, root: &str, opts: &Options) -> Result<Analysis, VerbError> {
    let prefix = with_slash(root);
    let scope = resolve_scope(root, opts.in_prefixes.as_deref().unwrap_or(&[]), opts.exclude.as_deref().unwrap_or(&[]))?;
    let filter = scope_where(&scope, None);
    let select: Vec<(String, String)> = [
        ("id", "id"),
        ("path", "path"),
        ("start_line", "start_line"),
        ("end_line", "end_line"),
        ("defined_symbols", "defined_symbols"),
        ("referenced_symbols", "referenced_symbols"),
        ("type_referenced_symbols", "type_referenced_symbols"),
        ("role", "role"),
        ("content_min_len", CONTENT_MIN_LEN_EXPR),
        ("content_max_len", CONTENT_MAX_LEN_EXPR),
    ]
    .iter()
    .map(|(a, b)| (a.to_string(), b.to_string()))
    .collect();
    let q = store.table.query().select(Select::dynamic(&select)).only_if(filter.clone()).limit(opts.max_rows);
    let raw_rows = json_rows(&collect(&q).await?);
    let rows: Vec<Chunk> = raw_rows.iter().map(|r| to_chunk(r, &prefix)).collect();
    let edges = file_edges(&rows);

    let mut candidates: Vec<(usize, Option<bool>)> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let meta_ok = !r.path.is_empty()
            && is_code_path(&r.path)
            && (opts.include_tests || !is_test_path(&r.rel_path))
            && (opts.include_eval || !is_eval_path(&r.rel_path))
            && !is_generated_path(&r.rel_path)
            && !r.defined.is_empty();
        if meta_ok {
            candidates.push((i, content_verdict(&raw_rows[i])));
        }
    }
    let undecided: Vec<String> = candidates
        .iter()
        .filter(|(i, v)| v.is_none() && !rows[*i].id.is_empty())
        .map(|(i, _)| rows[*i].id.clone())
        .collect();
    let hydrated = hydrate(store, &filter, &undecided, &["content"]).await?;
    let code_rows: Vec<Chunk> = candidates
        .iter()
        .filter(|(i, v)| match v {
            Some(b) => *b,
            None => hydrated.get(&rows[*i].id).is_some_and(|h| has_code_content(&str_or_empty(h.get("content")))),
        })
        .map(|(i, _)| rows[*i].clone())
        .collect();

    let mut ordered = code_rows.clone();
    ordered.sort_by_key(|c| stable_hash(&c.key()));
    let mut anchors: Vec<Chunk> = Vec::new();
    let mut i = 0;
    while i < ordered.len() && anchors.len() < opts.sample {
        let page = &ordered[i..(i + opts.sample).min(ordered.len())];
        let ids: Vec<String> = page.iter().filter(|r| !r.id.is_empty()).map(|r| r.id.clone()).collect();
        let fetched = hydrate(store, &filter, &ids, &["content", "vector"]).await?;
        for row in page {
            if anchors.len() >= opts.sample {
                break;
            }
            let mut anchor = row.clone();
            if let Some(extra) = fetched.get(&row.id) {
                anchor.content = str_or_empty(extra.get("content"));
                let v: Vec<f32> =
                    to_arr(extra.get("vector")).iter().filter_map(|x| x.as_f64().map(|f| f as f32)).collect();
                anchor.vector = Some(v);
            }
            if anchor.vector.as_ref().is_none_or(|v| v.is_empty()) {
                continue;
            }
            anchors.push(anchor);
        }
        i += opts.sample;
    }

    let keys = [
        "rawNeighbors",
        "sameChunk",
        "sameFile",
        "nonCode",
        "weakCode",
        "tests",
        "evalHarness",
        "generated",
        "sameDirBucket",
        "graphEdge",
        "belowThreshold",
    ];
    let mut filters: IndexMap<&str, usize> = keys.iter().map(|k| (*k, 0)).collect();
    let mut pairs: IndexMap<String, Pair> = IndexMap::new();
    let mut cols: Vec<(String, String)> = SURPRISE_COLUMNS.iter().map(|c| (c.to_string(), c.to_string())).collect();
    cols.push(("_distance".into(), "_distance".into()));
    for anchor in &anchors {
        let mut source = anchor.clone();
        let vector = source.vector.take().unwrap_or_default();
        let q = super::vector::configure_ann(store.table.query().nearest_to(vector)?)
            .select(Select::dynamic(&cols))
            .only_if(filter.clone())
            .limit(opts.neighbors + 8);
        let neighbors = json_rows(&collect(&q).await?);
        for raw in &neighbors {
            *filters.get_mut("rawNeighbors").unwrap() += 1;
            let target = to_chunk(raw, &prefix);
            let bump = |f: &mut IndexMap<&str, usize>, k: &str| *f.get_mut(k).unwrap() += 1;
            if source.key() == target.key() {
                bump(&mut filters, "sameChunk");
                continue;
            }
            if source.path == target.path {
                bump(&mut filters, "sameFile");
                continue;
            }
            if !is_code_path(&target.path) {
                bump(&mut filters, "nonCode");
                continue;
            }
            if trimmed_len(&target.content) < 80 || target.defined.is_empty() {
                bump(&mut filters, "weakCode");
                continue;
            }
            if !opts.include_tests && is_test_path(&target.rel_path) {
                bump(&mut filters, "tests");
                continue;
            }
            if is_generated_path(&target.rel_path) {
                bump(&mut filters, "generated");
                continue;
            }
            if !opts.include_eval && is_eval_path(&target.rel_path) {
                bump(&mut filters, "evalHarness");
                continue;
            }
            if directory_bucket(&source.rel_path, opts.dir_depth) == directory_bucket(&target.rel_path, opts.dir_depth) {
                bump(&mut filters, "sameDirBucket");
                continue;
            }
            if edges.contains(&format!("{}\0{}", source.path, target.path))
                || edges.contains(&format!("{}\0{}", target.path, source.path))
            {
                bump(&mut filters, "graphEdge");
                continue;
            }
            let distance = raw.get("_distance").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let similarity = 1.0 / (1.0 + distance.max(0.0));
            if similarity < opts.min_similarity {
                bump(&mut filters, "belowThreshold");
                continue;
            }
            let mut ks = [source.key(), target.key()];
            ks.sort();
            let key = ks.join("\0");
            if pairs.get(&key).is_none_or(|e| similarity > e.similarity) {
                pairs.insert(key, Pair { similarity, distance, source: source.clone(), target });
            }
        }
    }
    let mut accepted: Vec<Pair> = pairs.into_values().collect();
    accepted.sort_by(|a, b| {
        let d = a.distance - b.distance;
        let d = if d != 0.0 && !d.is_nan() { d } else { b.similarity - a.similarity };
        d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    let findings = build_findings(&accepted);
    let mut filters_json = Map::new();
    for (k, v) in filters {
        filters_json.insert(k.into(), json!(v));
    }
    let summary = json!({
        "projectRoot": root,
        "rows": rows.len(),
        "codeRows": code_rows.len(),
        "sampledAnchors": anchors.len(),
        "graphFileEdges": edges.len(),
        "options": opts.json(),
        "filters": filters_json,
        "acceptedPairs": accepted.len(),
        "acceptedFilePairs": findings.len(),
        "similarity": stats(&accepted.iter().map(|p| p.similarity).collect::<Vec<_>>()),
        "distance": stats(&accepted.iter().map(|p| p.distance).collect::<Vec<_>>()),
        "actionabilityScore": stats(&findings.iter().map(|f| f.1).collect::<Vec<_>>()),
    });
    Ok(Analysis { summary, findings })
}

fn pair_json(p: &Pair, parts: Option<&Value>) -> Value {
    let mut v = json!({
        "similarity": crate::search::num(p.similarity),
        "distance": crate::search::num(p.distance),
        "source": p.source.json(),
        "target": p.target.json(),
    });
    if let Some(parts) = parts {
        v["scoreParts"] = parts.clone();
    }
    v
}

/// `buildFindings`: one finding per file pair, sorted by score.
fn build_findings(pairs: &[Pair]) -> Vec<(Value, f64)> {
    let mut groups: IndexMap<String, Vec<&Pair>> = IndexMap::new();
    for p in pairs {
        let mut files = [p.source.path.clone(), p.target.path.clone()];
        files.sort();
        groups.entry(files.join("\0")).or_default().push(p);
    }
    let mut findings: Vec<(Value, f64, f64, usize, String)> = Vec::new();
    for group in groups.values() {
        let mut scored: Vec<(&Pair, Value, f64)> = group
            .iter()
            .map(|p| {
                let (parts, score, _) = score_pair(p, group.len());
                (*p, parts, score)
            })
            .collect();
        scored.sort_by(|a, b| {
            let mut d = b.2 - a.2;
            if d == 0.0 || d.is_nan() {
                d = b.0.similarity - a.0.similarity;
            }
            if d == 0.0 || d.is_nan() {
                d = a.0.distance - b.0.distance;
            }
            d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        let rep = &scored[0];
        let mut files = [&rep.0.source, &rep.0.target];
        files.sort_by(|a, b| locale_compare(&a.path, &b.path));
        let mut sims: Vec<f64> = group.iter().map(|p| p.similarity).collect();
        sims.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let max_sim = to_fixed(sims.last().copied().unwrap_or(0.0), 3);
        let reasons = rep.1["reasons"].clone();
        let finding = json!({
            "fileA": files[0].rel_path,
            "fileB": files[1].rel_path,
            "pairCount": group.len(),
            "maxSimilarity": crate::search::num(max_sim),
            "medianSimilarity": crate::search::num(to_fixed(quantile(&sims, 0.5), 3)),
            "representative": pair_json(rep.0, Some(&rep.1)),
            "examples": scored.iter().take(3).map(|s| pair_json(s.0, Some(&s.1))).collect::<Vec<_>>(),
            "score": crate::search::num(rep.2),
            "reasons": reasons,
            "topSimilarities": sims.iter().rev().take(5).map(|v| crate::search::num(to_fixed(*v, 3))).collect::<Vec<_>>(),
        });
        let label = format!("{}\0{}", files[0].rel_path, files[1].rel_path);
        findings.push((finding, rep.2, max_sim, group.len(), label));
    }
    findings.sort_by(|a, b| {
        let mut d = b.1 - a.1;
        if d == 0.0 || d.is_nan() {
            d = b.2 - a.2;
        }
        if d == 0.0 || d.is_nan() {
            d = b.3 as f64 - a.3 as f64;
        }
        if d != 0.0 && !d.is_nan() {
            return d.partial_cmp(&0.0).unwrap();
        }
        locale_compare(&a.4, &b.4)
    });
    findings.into_iter().map(|f| (f.0, f.1)).collect()
}

pub async fn surprises(ctx: &Ctx<'_>, payload: &Row) -> VerbResult {
    let root = assert_readable_project(ctx, payload.get("projectRoot"))?;
    let empty = Map::new();
    let raw = payload.get("options").and_then(|v| v.as_object()).unwrap_or(&empty);
    let prefix_list = |v: Option<&Value>| -> Result<Option<Vec<String>>, VerbError> {
        match v {
            Some(Value::Array(a)) if !a.is_empty() => {
                Ok(Some(a.iter().map(|x| crate::paths::contained(&root, &js_to_string(x))).collect::<Result<_, _>>()?))
            }
            _ => Ok(None),
        }
    };
    let opts = Options {
        sample: clamp_int(raw.get("sample"), 160, 1, 10_000) as usize,
        neighbors: clamp_int(raw.get("neighbors"), 20, 1, 200) as usize,
        dir_depth: clamp_int(raw.get("dirDepth"), 3, 1, 20) as usize,
        min_similarity: raw
            .get("minSimilarity")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0),
        max_rows: clamp_int(raw.get("maxRows"), 50_000, 1, MAX_SURPRISE_ROWS) as usize,
        include_tests: truthy(raw.get("includeTests")),
        include_eval: truthy(raw.get("includeEval")),
        in_prefixes: prefix_list(raw.get("in"))?,
        exclude: prefix_list(raw.get("exclude"))?,
    };
    let top = clamp_int(payload.get("top"), 20, 1, 100) as usize;
    crate::daemon::control::idle::touch();
    let a = analyze(ctx.store()?, &root, &opts).await?;
    let findings: Vec<Value> = a.findings.into_iter().take(top).map(|f| f.0).collect();
    Ok(json!({"ok": true, "summary": a.summary, "findings": findings}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_fixed_rounds_ties_up() {
        assert_eq!(to_fixed(0.0625, 3), 0.063);
        assert_eq!(to_fixed(0.8604, 3), 0.86);
        assert_eq!(to_fixed(-0.0625, 3), -0.063);
        assert_eq!(to_fixed(1.0005, 3), 1.0);
    }

    #[test]
    fn helpers_follow_node() {
        assert_eq!(dirname("a/b/c.ts"), "a/b");
        assert_eq!(dirname("c.ts"), ".");
        assert_eq!(directory_bucket("a/b/c/d/e.ts", 3), "a/b/c");
        assert_eq!(stable_hash(""), 2166136261);
        assert!(is_test_path("src/foo.test.ts"));
        assert!(is_test_path("ios/AppTests/x.swift"));
        let t = symbol_tokens("parseHTTPRequest_body");
        assert!(t.contains("parse") && t.contains("body"));
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn buckets_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(directory_bucket(r"src\a\b.ts", 1), "src");
            assert_eq!(directory_bucket(r"src\a\b.ts", 2), r"src\a");
            assert_eq!(directory_bucket("b.ts", 2), ".");
        });
    }
}
