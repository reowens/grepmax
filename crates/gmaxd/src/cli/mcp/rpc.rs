//! `serveStdio(createServer, {legacy: "serve"})` for the legacy (2025) era:
//! `StdioServerTransport`'s newline framing (`ReadBuffer`: `\r` stripped,
//! unparsable lines skipped), the strict JSON-RPC message shapes, and the
//! `Server`/`McpServer` handlers for `initialize`, `ping`, `tools/list` and
//! `tools/call`. Messages are answered as `JSON.stringify` writes them.

use super::{exec::Exec, schema, tools};
use crate::cli::{out, repo_status, table};
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};

/// `SUPPORTED_PROTOCOL_VERSIONS`' legacy subset, newest first.
const LEGACY_VERSIONS: [&str; 5] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];
const MAX_BUFFER: usize = 10 * 1024 * 1024;

/// `MCP_CORE_TOOLS`, in registration order for the core profile.
const CORE_TOOLS: [&str; 8] =
    ["semantic_search", "repo_status", "list_projects", "list_symbols", "extract_symbol", "code_skeleton", "trace_calls", "impact_analysis"];

const INSTRUCTIONS: &str = "Use repo_status for bounded current-repo setup/status, including unregistered roots; it does not open the index or start services. gmax is a local semantic code-search index over one or more projects. By default tools operate on the project at the server's working directory. If you are NOT inside a specific repo, or want a different one: call `list_projects` to see what's indexed, then pass `projects:\"name\"` (or `scope:\"all\"`) to `semantic_search`. When the working directory isn't an indexed project, `semantic_search` errors instead of searching everything implicitly. Prefer `semantic_search` (detail:'pointer') for discovery, then `extract_symbol`/`code_skeleton` to read, and `trace_calls`/`impact_analysis` for call-graph questions. ";
const INSTRUCTIONS_FULL: &str = "Use `peek_symbol` for compact reads, `find_tests` for test discovery, `audit` and experimental `surprising_connections` for orientation. ";
const INSTRUCTIONS_CORE: &str = "Core profile: use list_symbols for symbol discovery. ";
const INSTRUCTIONS_END: &str =
    "Index reads may acquire leases/start watching and write query logs. Tool profiles are fixed at startup; selecting another requires a client-owned reconnect.";

struct Server {
    tools: Vec<Value>,
    instructions: String,
}

impl Server {
    /// `createServer()`: the catalog dumped from Node (`catalog.json`) for the
    /// profile, with repo_status's launch-time index state.
    fn new(core: bool) -> Server {
        let catalog: Value = serde_json::from_str(include_str!("catalog.json")).expect("catalog.json");
        let mut full: Vec<Value> = catalog["full"].as_array().cloned().unwrap_or_default();
        let launch = repo_status::read_repo_status(None);
        let state = crate::cli::store_access::js_string(launch.get("indexState").unwrap_or(&Value::Null));
        for t in full.iter_mut().filter(|t| t["name"] == "repo_status") {
            let d = format!("{} Launch repo index state: {state}.", t["description"].as_str().unwrap_or(""));
            t["description"] = Value::String(d);
        }
        let tools = if core {
            CORE_TOOLS.iter().filter_map(|n| full.iter().find(|t| t["name"] == *n).cloned()).collect()
        } else {
            full
        };
        let profile = if core { INSTRUCTIONS_CORE } else { INSTRUCTIONS_FULL };
        let instructions = format!("{}\n{INSTRUCTIONS}{profile}{INSTRUCTIONS_END}", repo_status::format_repo_context(&launch, false));
        Server { tools, instructions }
    }
}

pub(super) fn write(msg: &Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(format!("{}\n", out::json_stringify(msg)).as_bytes());
    let _ = stdout.flush();
}

fn result(id: &Value, r: Value) {
    write(&json!({"result": r, "jsonrpc": "2.0", "id": id}));
}

fn error(id: &Value, code: i64, message: &str) {
    write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

/// A zod `invalid_type` issue as `JSON.stringify(issues, null, 2)` shows it.
fn type_issue(expected: &str, path: &[&str], got: Option<&Value>) -> Value {
    let received = match got {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
    };
    json!({"expected": expected, "code": "invalid_type", "path": path, "message": format!("Invalid input: expected {expected}, received {received}")})
}

fn dump(issues: &[Value]) -> String {
    serde_json::to_string_pretty(issues).unwrap_or_default()
}

fn is_type(v: Option<&Value>, ty: &str) -> bool {
    match (ty, v) {
        ("string", Some(Value::String(_))) | ("object", Some(Value::Object(_))) => true,
        ("record", Some(Value::Object(_))) => true,
        _ => false,
    }
}

/// The strict `JSONRPCMessageSchema` union: `Some((id, method))` for a
/// request or notification (`id` null), `None` for a response or an
/// invalid message.
fn classify(v: &Value) -> Option<(Value, String, Option<Value>)> {
    let o = v.as_object()?;
    if o.get("jsonrpc") != Some(&json!("2.0")) {
        return None;
    }
    let method = o.get("method")?.as_str()?.to_string();
    let params = o.get("params").cloned();
    if params.as_ref().is_some_and(|p| !p.is_object()) {
        return None;
    }
    let allowed = ["jsonrpc", "id", "method", "params"];
    if o.keys().any(|k| !allowed.contains(&k.as_str())) {
        return None;
    }
    match o.get("id") {
        None => Some((Value::Null, method, params)),
        Some(id @ Value::String(_)) => Some((id.clone(), method, params)),
        Some(id @ Value::Number(n)) if n.is_i64() || n.is_u64() => Some((id.clone(), method, params)),
        _ => None,
    }
}

/// `serveStdio`: read until stdin closes, then exit 0 as `exit()` does.
pub fn serve(core: bool) -> i32 {
    let server = Server::new(core);
    let mut stdin = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdin.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return 0,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') {
            return 0;
        }
        if line.len() > MAX_BUFFER {
            out::stderr(&format!("[ERROR] [MCP] Transport error: Error: ReadBuffer exceeded maximum size of {MAX_BUFFER} bytes\n"));
            return 0;
        }
        let text = String::from_utf8_lossy(&line[..line.len() - 1]);
        let text = text.strip_suffix('\r').unwrap_or(&text);
        let Ok(v) = serde_json::from_str::<Value>(text) else { continue };
        match classify(&v) {
            Some((id, method, params)) if !id.is_null() => request(&server, &id, &method, params),
            Some(_) => {}
            None if v.get("result").is_some() || v.get("error").is_some() => {}
            None => out::stderr("[ERROR] [MCP] Transport error: invalid JSON-RPC message\n"),
        }
    }
}

fn request(server: &Server, id: &Value, method: &str, params: Option<Value>) {
    let p = params.as_ref().and_then(Value::as_object);
    match method {
        "initialize" => {
            let mut issues = vec![];
            if p.is_none() {
                issues.push(type_issue("object", &["params"], None));
            } else {
                let p = p.unwrap();
                for (key, ty) in [("protocolVersion", "string"), ("capabilities", "object"), ("clientInfo", "object")] {
                    if !is_type(p.get(key), ty) {
                        issues.push(type_issue(ty, &["params", key], p.get(key)));
                    }
                }
                if let Some(info) = p.get("clientInfo").and_then(Value::as_object) {
                    for key in ["name", "version"] {
                        if !is_type(info.get(key), "string") {
                            issues.push(type_issue("string", &["params", "clientInfo", key], info.get(key)));
                        }
                    }
                }
            }
            if !issues.is_empty() {
                return error(id, -32603, &dump(&issues));
            }
            let asked = p.and_then(|p| p.get("protocolVersion")).and_then(Value::as_str).unwrap_or("");
            let version = if LEGACY_VERSIONS.contains(&asked) { asked } else { LEGACY_VERSIONS[0] };
            result(
                id,
                json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}},
                    "serverInfo": {"name": "gmax", "version": table::version()}, "instructions": server.instructions}),
            );
        }
        "ping" => result(id, json!({})),
        "tools/list" => {
            if let Some(c) = p.and_then(|p| p.get("cursor")).filter(|c| !c.is_string()) {
                return error(id, -32603, &dump(&[type_issue("string", &["params", "cursor"], Some(c))]));
            }
            result(id, json!({"tools": server.tools}));
        }
        "tools/call" => call(server, id, p),
        _ => error(id, -32601, "Method not found"),
    }
}

fn call(server: &Server, id: &Value, p: Option<&Map<String, Value>>) {
    let invalid = |issue: Value| error(id, -32602, &format!("Invalid tools/call request: {}", dump(&[issue])));
    let Some(p) = p else { return invalid(type_issue("object", &["params"], None)) };
    let Some(name) = p.get("name").and_then(Value::as_str) else {
        return invalid(type_issue("string", &["params", "name"], p.get("name")));
    };
    if let Some(a) = p.get("arguments").filter(|a| !a.is_object()) {
        return invalid(type_issue("record", &["params", "arguments"], Some(a)));
    }
    let Some(tool) = server.tools.iter().find(|t| t["name"] == name) else {
        return error(id, -32602, &format!("Tool {name} not found"));
    };
    let empty = Map::new();
    let args = p.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
    let args = match schema::parse_args(&tool["inputSchema"], args) {
        Ok(a) => a,
        Err(issues) => return result(id, tool_error(&format!("Input validation error: Invalid arguments for tool {name}: {issues}"))),
    };
    if name == "repo_status" {
        return result(id, repo_status_tool(&args));
    }
    if !tools::PORTED.contains(&name) {
        return result(id, tool_error(&format!("gmax: {name} is not ported to the Rust MCP server yet; unset GMAX_RUST_MCP to use Node's")));
    }
    let token = p.get("_meta").and_then(|m| m.get("progressToken")).cloned();
    result(id, tools::call(name, args, &Exec::new(token)));
}

fn tool_error(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

/// The `repo_status` tool: `getRepoStatus(args.cwd ?? process.cwd())`.
fn repo_status_tool(args: &Map<String, Value>) -> Value {
    let status = repo_status::get_repo_status(args.get("cwd").and_then(Value::as_str));
    let text = repo_status::format_repo_context(&status, false);
    json!({"content": [{"type": "text", "text": text}], "structuredContent": status})
}
