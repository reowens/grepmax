//! `gmax mcp --existing-index-only`, the document-search bridge
//! (`src/lib/mcp/document-search.ts`): the same `serveStdio` loop as `gmax
//! mcp` (`rpc.rs`), answering as `gmax-document-search` version `1` with no
//! instructions, a 1 MiB read buffer and no transport diagnostics, and two
//! tools that ask a running daemon's `documents.*` commands. Nothing here
//! starts a daemon, loads a model or writes a file.
//!
//! The checks and allowlists are the daemon's port of
//! `document-contract.ts` (`daemon/commands/documents/contract.rs`).

use super::exec::Signal;
use super::rpc;
use crate::cli::out;
use crate::daemon::commands::documents::contract::{self, Context, Fail};
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The two `registerTool` calls as `tools/list` shows them.
const TOOLS: &str = r#"[{"name":"document_search_status","inputSchema":{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"paths":{"maxItems":2000,"type":"array","items":{"type":"string"}}},"required":["paths"]},"annotations":{"readOnlyHint":true,"destructiveHint":false}},{"name":"semantic_search","inputSchema":{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"query":{"type":"string","minLength":1,"maxLength":500},"prefixes":{"minItems":1,"maxItems":32,"type":"array","items":{"type":"string"}}},"required":["query","prefixes"]},"annotations":{"readOnlyHint":true,"destructiveHint":false}}]"#;

/// `runDocumentSearchBridge()`.
pub fn serve() -> i32 {
    let tools: Vec<Value> = serde_json::from_str(TOOLS).expect("bridge tools");
    rpc::serve_as(rpc::Server::bridge("gmax-document-search", "1", tools, contract::LIMIT_FRAME_BYTES as usize, answer))
}

/// `path.resolve(process.env.GMAX_HOME ?? path.join(os.homedir(), ".gmax"))`:
/// an empty `GMAX_HOME` is the working directory.
fn home() -> String {
    let given = std::env::var("GMAX_HOME").ok().unwrap_or_else(|| format!("{}/.gmax", std::env::var("HOME").unwrap_or_default()));
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into());
    crate::paths::resolve(&cwd, &given)
}

/// `{...response, contractVersion, capabilities}`.
fn with_contract(mut response: Value) -> Value {
    if let Value::Object(o) = &mut response {
        o.insert("contractVersion".into(), json!(1));
        o.insert(
            "capabilities".into(),
            json!({"existingIndexOnly": 1, "queryLogging": false, "watch": false, "runtimeStartup": false}),
        );
    }
    response
}

/// The tools' shared handler, `call(name, args, signal)`: the request's
/// signal joined with the deadline (`AbortSignal.any`), so a cancelled call
/// sends nothing more and drops the command it waits on.
fn answer(name: &str, args: &Map<String, Value>, signal: &Signal) -> Value {
    let until = Until { deadline: Instant::now() + Duration::from_millis(contract::DEADLINE_MS), signal };
    finish(respond(name, args, &until).unwrap_or_else(|state| contract::failure(&state)))
}

/// How often a wait on the daemon looks for a cancel.
const CANCEL_POLL: Duration = Duration::from_millis(20);

struct Until<'a> {
    deadline: Instant,
    signal: &'a Signal,
}

/// The contract fields added, the answer replaced by `no_coverage` above the
/// frame limit less 4096 bytes, and the state as its text.
fn finish(response: Value) -> Value {
    let mut structured = with_contract(response);
    if out::json_stringify(&structured).len() as u64 > contract::LIMIT_FRAME_BYTES - 4096 {
        structured = with_contract(contract::failure("no_coverage"));
    }
    let text = structured.get("state").and_then(Value::as_str).unwrap_or("search_unavailable").to_string();
    json!({"content": [{"type": "text", "text": text}], "structuredContent": structured})
}

/// The context and paths are resolved before the daemon is asked, so a bad
/// path is `no_coverage` with no daemon running.
fn respond(name: &str, args: &Map<String, Value>, until: &Until) -> Result<Value, Fail> {
    let home = home();
    let socket = node_path::join(&home, "daemon.sock");
    let cwd = std::env::current_dir().map_err(|e| format!("io: {e}"))?;
    let stores = std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".gmax").join("stores.json");
    let secondary = std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1");
    let ctx = contract::select_context(&home, &cwd.to_string_lossy(), &stores, secondary)?;
    let status = name == "document_search_status";
    let (values, requested) =
        if status { contract::coverage_paths(args.get("paths"), &ctx)? } else { (contract::prefixes(args.get("prefixes"), &ctx)?, 0) };
    let ping = send(&socket, &json!({"cmd": "ping"}), until);
    if ping.get("ok") != Some(&Value::Bool(true)) {
        return Err(ping.get("state").and_then(Value::as_str).unwrap_or("daemon_unavailable").into());
    }
    if ping.pointer("/capabilities/existingIndexOnlySearch").and_then(Value::as_f64) != Some(1.0) {
        return Err(contract::fail("unsupported_daemon"));
    }
    if ping.get("ready") != Some(&Value::Bool(true)) {
        return Err(contract::fail("index_unavailable"));
    }
    let Some(generation) = contract::generation(ping.get("resourceGeneration")) else {
        return Err(contract::fail("embedding_mismatch"));
    };
    let mut cmd = json!({
        "cmd": if status { "documents.status" } else { "documents.search" },
        "contractVersion": 1, "checkout": ctx.checkout, "projectRoot": ctx.wire_root, "store": ctx.store,
        "generation": ping["resourceGeneration"],
    });
    if status {
        cmd["paths"] = args.get("paths").cloned().unwrap_or(Value::Null);
    } else {
        cmd["query"] = args.get("query").cloned().unwrap_or(Value::Null);
        cmd["prefixes"] = json!(values);
    }
    let result = send(&socket, &cmd, until);
    if result.get("ok") != Some(&Value::Bool(true)) {
        return Err(result.get("state").and_then(Value::as_str).unwrap_or("search_unavailable").into());
    }
    if result.get("root").and_then(Value::as_str) != Some(ctx.root.as_str())
        || result.get("store").and_then(Value::as_str) != Some(ctx.store.as_str())
        || contract::generation(result.get("generation")) != Some(generation)
    {
        return Err(contract::fail("embedding_mismatch"));
    }
    Ok(if status { coverage(&result, &ctx, &values, requested) } else { matches(&result, &ctx, &values) })
}

/// `sendDocumentCommand(socketPath, cmd, signal)`: the first line the daemon
/// answers, as an object, or the failure that stands for it. A cancel
/// before the command is sent, or while its answer is awaited, closes the
/// socket and is `cancelled`.
fn send(socket: &str, cmd: &Value, until: &Until) -> Value {
    let remaining = || until.deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let lapsed = |e: &std::io::Error| matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut);
    let cancelled = || until.signal.aborted.load(Ordering::SeqCst);
    let Some(left) = remaining() else { return contract::failure("timeout") };
    if cancelled() {
        return contract::failure("cancelled");
    }
    let Ok(mut stream) = UnixStream::connect(socket) else { return contract::failure("daemon_unavailable") };
    let _ = stream.set_write_timeout(Some(left));
    if let Err(e) = stream.write_all(format!("{}\n", out::json_stringify(cmd)).as_bytes()) {
        return contract::failure(if lapsed(&e) { "timeout" } else { "daemon_unavailable" });
    }
    let mut buffer = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if cancelled() {
            return contract::failure("cancelled");
        }
        let Some(left) = remaining() else { return contract::failure("timeout") };
        let wait = left.min(CANCEL_POLL);
        let _ = stream.set_read_timeout(Some(wait));
        let n = match stream.read(&mut chunk) {
            Ok(0) => return contract::failure("daemon_unavailable"),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if lapsed(&e) && wait < left => continue,
            Err(e) => return contract::failure(if lapsed(&e) { "timeout" } else { "daemon_unavailable" }),
        };
        buffer.extend_from_slice(&chunk[..n]);
        if buffer.len() as u64 > contract::LIMIT_FRAME_BYTES {
            return contract::failure("search_unavailable");
        }
        if let Some(nl) = buffer.iter().position(|b| *b == b'\n') {
            return match serde_json::from_str::<Value>(&String::from_utf8_lossy(&buffer[..nl])) {
                Ok(v @ Value::Object(_)) => v,
                _ => contract::failure("search_unavailable"),
            };
        }
    }
}

/// `pointerHash(row)`: the row's content hash when it is a sha256 in hex.
fn pointer_hash(row: &Value, out: &mut Map<String, Value>) {
    let hash = row.get("hash").and_then(Value::as_str);
    if row.get("hashAlgorithm").and_then(Value::as_str) == Some("sha256-bytes")
        && let Some(hash) = hash.filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    {
        out.insert("hash".into(), json!(hash));
        out.insert("hashAlgorithm".into(), json!("sha256-bytes"));
    }
}

/// `documentQueryState(value)` for any value.
fn query_state(value: Option<&Value>) -> &str {
    contract::query_state(value.and_then(Value::as_str).unwrap_or(""))
}

/// `document_search_status`'s ready answer: the asked-for rows the daemon
/// covers, each once, as real paths.
fn coverage(result: &Value, ctx: &Context, values: &[String], requested: usize) -> Value {
    let rows = result.get("covered").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut covered: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for row in rows.iter().take(contract::LIMIT_PATHS) {
        let Some(p) = row.get("path").and_then(Value::as_str).filter(|p| values.iter().any(|v| v == p)) else { continue };
        let Some(p) = contract::canonical_pointer(p, ctx) else { continue };
        if seen.contains(&p) {
            continue;
        }
        seen.push(p.clone());
        let mut entry = Map::new();
        entry.insert("path".into(), json!(p));
        pointer_hash(row, &mut entry);
        if let Some(m) = row.get("indexedMtimeMs").filter(|m| m.as_f64().and_then(contract::mtime).is_some()) {
            entry.insert("indexedMtimeMs".into(), m.clone());
        }
        covered.push(Value::Object(entry));
    }
    let state = query_state(result.get("queryState"));
    let index_state = contract::index_state(result.get("indexState").unwrap_or(&Value::Null));
    let partial = covered.len() != requested
        || index_state.get("degraded") == Some(&Value::Bool(true))
        || result.pointer("/coverage/partial") == Some(&Value::Bool(true));
    json!({
        "state": "ready",
        "generation": result["generation"],
        "project": {
            "root": ctx.root, "store": ctx.store,
            "lastIndexed": contract::indexed_at(result.get("lastIndexed")).or_else(|| ctx.last_indexed.clone()),
        },
        "embeddingReady": result.get("embeddingReady") == Some(&Value::Bool(true)) && state == "ready",
        "queryState": state,
        "covered": covered,
        "coverage": {"requested": requested, "indexed": covered.len(), "partial": partial},
        "indexState": index_state,
    })
}

/// `Number.isInteger(value)`.
fn integer(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite() && n.fract() == 0.0)
}

/// `semantic_search`'s ready answer: matches with real paths under a
/// requested prefix and sane line numbers and scores.
fn matches(result: &Value, ctx: &Context, values: &[String]) -> Value {
    let rows = result.get("matches").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let mut kept: Vec<Value> = Vec::new();
    for row in rows.iter().take(contract::CANDIDATES) {
        let Some(p) = row.get("path").and_then(Value::as_str).and_then(|p| contract::canonical_pointer(p, ctx)) else { continue };
        let wire = node_path::join(&ctx.wire_root, &node_path::relative(&ctx.root, &p));
        let under = values.iter().any(|prefix| wire == *prefix || wire.starts_with(&format!("{prefix}/")));
        let start = integer(row.get("startLine")).filter(|s| *s > 0.0);
        let lines = start.is_some_and(|s| integer(row.get("endLine")).is_some_and(|e| e >= s));
        if !under || !lines || !row.get("score").is_some_and(Value::is_number) {
            continue;
        }
        let mut entry = Map::new();
        entry.insert("path".into(), json!(p));
        for key in ["startLine", "endLine", "score"] {
            entry.insert(key.into(), row[key].clone());
        }
        pointer_hash(row, &mut entry);
        kept.push(Value::Object(entry));
    }
    json!({
        "state": "ready",
        "generation": result["generation"],
        "root": ctx.root,
        "store": ctx.store,
        "matches": kept,
        "indexState": contract::index_state(result.get("indexState").unwrap_or(&Value::Null)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(dir: &str) -> Context {
        Context { root: dir.into(), wire_root: dir.into(), checkout: dir.into(), store: "/h/lancedb".into(), last_indexed: None }
    }

    #[test]
    fn coverage_keeps_asked_rows_once() {
        let dir = std::env::temp_dir().join(format!("gmax-bridge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap().to_string_lossy().into_owned();
        let a = format!("{dir}/a.md");
        std::fs::write(&a, "# a\n").unwrap();
        let hash = "0".repeat(64);
        let result = json!({"generation": 3, "queryState": "busy", "embeddingReady": true, "lastIndexed": "nope",
            "covered": [{"path": a, "hash": hash, "hashAlgorithm": "sha256-bytes", "indexedMtimeMs": 5.5},
                {"path": a}, {"path": format!("{dir}/b.md")}, null, 7],
            "indexState": {"indexing": false, "pendingFiles": -1}});
        let got = coverage(&result, &ctx(&dir), std::slice::from_ref(&a), 2);
        assert_eq!(
            out::json_stringify(&got),
            out::json_stringify(&json!({"state": "ready", "generation": 3,
                "project": {"root": dir, "store": "/h/lancedb", "lastIndexed": null},
                "embeddingReady": false, "queryState": "busy",
                "covered": [{"path": a, "hash": hash, "hashAlgorithm": "sha256-bytes", "indexedMtimeMs": 5.5}],
                "coverage": {"requested": 2, "indexed": 1, "partial": true},
                "indexState": {"indexing": false, "degraded": true}}))
        );
        let found = matches(
            &json!({"generation": 3, "matches": [
                {"path": a, "startLine": 1, "endLine": 1, "score": 0.5, "hash": "x", "hashAlgorithm": "sha256-bytes"},
                {"path": a, "startLine": 0, "endLine": 1, "score": 0.5},
                {"path": a, "startLine": 2, "endLine": 1, "score": 0.5},
                {"path": a, "startLine": 1.5, "endLine": 2, "score": 0.5},
                {"path": a, "startLine": 1, "endLine": 2, "score": "1"}]}),
            &ctx(&dir),
            &[format!("{dir}/a")],
        );
        assert_eq!(found["matches"], json!([]));
        let found = matches(&json!({"matches": [{"path": a, "startLine": 1, "endLine": 3, "score": 0.5}]}), &ctx(&dir), std::slice::from_ref(&dir));
        assert_eq!(found["matches"], json!([{"path": a, "startLine": 1, "endLine": 3, "score": 0.5}]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn oversized_answers_are_no_coverage() {
        let answer = finish(json!({"state": "ready", "pad": "x".repeat(1024 * 1024)}));
        assert_eq!(
            out::json_stringify(&answer),
            r#"{"content":[{"type":"text","text":"no_coverage"}],"structuredContent":{"ok":false,"state":"no_coverage","contractVersion":1,"capabilities":{"existingIndexOnly":1,"queryLogging":false,"watch":false,"runtimeStartup":false}}}"#
        );
    }
}
