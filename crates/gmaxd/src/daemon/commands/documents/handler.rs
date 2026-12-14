//! `handleDocumentSearch` (`src/lib/daemon/document-search-handler.ts`):
//! `documents.status` answers which Markdown files the index covers and at
//! which hash; `documents.search` runs 1 dense vector search over Markdown
//! rows under the given prefixes. Both read only what already exists.

use super::contract::{self, CANDIDATES, Context, DEADLINE_MS, Fail, LIMIT_QUERY, fail, js_number};
use crate::daemon::Cmd;
use crate::meta::entry::MetaEntry;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// A row the vector search returns: `path`, `start_line`, `end_line` and
/// `_distance` as JSON cells.
pub type Row = Map<String, Value>;

/// `DocumentSearchDeps`: what the daemon supplies.
pub trait Deps {
    /// `PATHS.globalRoot`.
    fn home(&self) -> String;
    /// `storesFilePath()`, under the user's home.
    fn stores_file(&self) -> std::path::PathBuf;
    /// `GMAX_SECONDARY_STORE === "1"`.
    fn secondary_store(&self) -> bool;
    fn state(&self) -> String;
    /// The daemon's resource generation, `null` before it has one.
    fn generation(&self) -> Option<f64>;
    /// `ready`, or the state that refuses the project; an error is a
    /// registry that cannot be read.
    fn embedding_state(&self, wire_root: &str) -> Result<String, Fail>;
    fn meta(&self, file: &str) -> Result<Option<MetaEntry>, Fail>;
    fn query_state(&self) -> String;
    fn encode(&self, query: &str) -> Result<Vec<f32>, Fail>;
    /// The cosine vector search under `filter`, at most `limit` rows, given
    /// `timeout` to finish.
    async fn vector_search(&self, dense: Vec<f32>, filter: String, limit: usize, timeout: Duration) -> Result<Vec<Row>, Fail>;
    fn index_state(&self, root: &str) -> Value;
    fn last_indexed(&self, root: &str) -> Result<Option<Value>, Fail>;
}

/// The answer to a `documents.status` or `documents.search` request.
pub async fn handle(deps: &impl Deps, cmd: &Cmd) -> Value {
    let deadline = Instant::now() + Duration::from_millis(DEADLINE_MS);
    match run(deps, cmd, deadline).await {
        Ok(v) => v,
        Err(e) => contract::failure(&e),
    }
}

fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `hash` and `hashAlgorithm` from an entry written with the byte digest.
fn hash_fields(entry: &MetaEntry, out: &mut Map<String, Value>) {
    if entry.hash_version() == Some(1.0) {
        if let Some(h) = entry.hash().filter(|h| is_hash(h)) {
            out.insert("hash".into(), json!(h));
            out.insert("hashAlgorithm".into(), json!("sha256-bytes"));
        }
    }
}

async fn run(deps: &impl Deps, cmd: &Cmd, deadline: Instant) -> Result<Value, Fail> {
    let refuse = |s: &str| Ok(contract::failure(s));
    if cmd.get("contractVersion").and_then(|v| v.as_number()).and_then(|n| n.as_f64()) != Some(contract::CONTRACT_VERSION) {
        return refuse("unsupported_tool");
    }
    let state = deps.state();
    if state != "ready" {
        return refuse(&state);
    }
    let Some(checkout) = cmd.get("checkout").and_then(Value::as_str) else { return refuse("no_index") };
    let ctx = contract::select_context(&deps.home(), checkout, &deps.stores_file(), deps.secondary_store())?;
    if cmd.get("projectRoot").and_then(Value::as_str) != Some(ctx.wire_root.as_str())
        || cmd.get("store").and_then(Value::as_str) != Some(ctx.store.as_str())
    {
        return refuse("store_unavailable");
    }
    let embedding = deps.embedding_state(&ctx.wire_root)?;
    if embedding != "ready" {
        return refuse(&embedding);
    }
    let Some(generation) = deps.generation().filter(|g| contract::generation(Some(&js_number(*g))).is_some()) else {
        return refuse("index_unavailable");
    };
    if contract::generation(cmd.get("generation")) != Some(generation) {
        return refuse("embedding_mismatch");
    }
    let recheck = || -> Result<(), Fail> {
        if Instant::now() >= deadline {
            return Err(fail("timeout"));
        }
        let state = deps.state();
        if state != "ready" {
            return Err(state);
        }
        if deps.generation() != Some(generation) || deps.embedding_state(&ctx.wire_root)? != "ready" {
            return Err(fail("embedding_mismatch"));
        }
        Ok(())
    };
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("root".into(), json!(ctx.root));
    out.insert("store".into(), json!(ctx.store));
    out.insert("generation".into(), js_number(generation));
    match cmd.get("cmd").and_then(Value::as_str) {
        Some("documents.status") => status(deps, cmd, &ctx, out, recheck),
        Some("documents.search") => search(deps, cmd, &ctx, out, recheck, deadline).await,
        _ => refuse("unsupported_tool"),
    }
}

fn status(
    deps: &impl Deps,
    cmd: &Cmd,
    ctx: &Context,
    mut out: Map<String, Value>,
    recheck: impl Fn() -> Result<(), Fail>,
) -> Result<Value, Fail> {
    let (paths, requested) = contract::coverage_paths(cmd.get("paths"), ctx)?;
    let mut covered = Vec::new();
    for file in paths {
        let Some(entry) = deps.meta(&file)? else { continue };
        if entry.has_vectors() != Some(true) {
            continue;
        }
        let mut c = Map::new();
        c.insert("path".into(), json!(file));
        hash_fields(&entry, &mut c);
        if let Some(m) = entry.mtime_ms().and_then(contract::mtime) {
            c.insert("indexedMtimeMs".into(), js_number(m));
        }
        covered.push(Value::Object(c));
    }
    recheck()?;
    let state = deps.query_state();
    let state = contract::query_state(&state);
    let last_indexed = contract::indexed_at(deps.last_indexed(&ctx.wire_root)?.as_ref()).or_else(|| ctx.last_indexed.clone());
    let indexed = covered.len();
    out.insert("embeddingReady".into(), json!(state == "ready"));
    out.insert("queryState".into(), json!(state));
    out.insert("lastIndexed".into(), json!(last_indexed));
    out.insert("indexState".into(), contract::index_state(&deps.index_state(&ctx.wire_root)));
    out.insert("covered".into(), Value::Array(covered));
    out.insert("coverage".into(), json!({"requested": requested, "indexed": indexed, "partial": indexed != requested}));
    Ok(Value::Object(out))
}

/// `Number.isInteger(v)` for a JSON cell.
fn integer(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|f| f.is_finite() && f.fract() == 0.0)
}

async fn search(
    deps: &impl Deps,
    cmd: &Cmd,
    ctx: &Context,
    mut out: Map<String, Value>,
    recheck: impl Fn() -> Result<(), Fail>,
    deadline: Instant,
) -> Result<Value, Fail> {
    let query = match cmd.get("query").and_then(Value::as_str) {
        Some(q) if !contract::js_blank(q) && contract::js_len(q) <= LIMIT_QUERY => q,
        _ => return Ok(contract::failure("search_unavailable")),
    };
    let prefixes = contract::prefixes(cmd.get("prefixes"), ctx)?;
    let state = deps.query_state();
    if state != "ready" {
        return Ok(contract::failure(&state));
    }
    recheck()?;
    let dense = deps.encode(query)?;
    recheck()?;
    if dense.is_empty() || !dense.iter().all(|v| v.is_finite()) {
        return Ok(contract::failure("embedding_unavailable"));
    }
    recheck()?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.as_millis() == 0 {
        return Err(fail("timeout"));
    }
    let rows = deps.vector_search(dense, contract::document_filter(&prefixes), CANDIDATES, remaining).await?;
    recheck()?;
    let mut matches = Vec::new();
    for row in rows.iter().take(CANDIDATES) {
        let Some(path) = row.get("path").and_then(Value::as_str) else { continue };
        if !prefixes.iter().any(|p| path == p || path.starts_with(&format!("{p}{}", crate::walk::node_path::sep()))) {
            continue;
        }
        let Some(file) = contract::canonical_pointer(path, ctx) else { continue };
        let (Some(start), Some(end)) = (integer(row.get("start_line")), integer(row.get("end_line"))) else { continue };
        let Some(distance) = row.get("_distance").and_then(Value::as_f64).filter(|d| d.is_finite()) else { continue };
        if start < 0.0 || end < start {
            continue;
        }
        let mut m = Map::new();
        m.insert("path".into(), json!(file));
        m.insert("startLine".into(), js_number(start + 1.0));
        m.insert("endLine".into(), js_number(end + 1.0));
        m.insert("score".into(), js_number(1.0 / (1.0 + distance.max(0.0))));
        // A row kept across edits carries the hash it was written at; the
        // file's current byte digest is the metadata entry's.
        if let Some(entry) = deps.meta(path)?.filter(|e| e.has_vectors() == Some(true)) {
            hash_fields(&entry, &mut m);
        }
        matches.push(Value::Object(m));
    }
    out.insert("indexState".into(), contract::index_state(&deps.index_state(&ctx.wire_root)));
    out.insert("matches".into(), Value::Array(matches));
    out.insert("retrieval".into(), json!("dense"));
    out.insert("candidateLimit".into(), json!(CANDIDATES));
    Ok(Value::Object(out))
}
