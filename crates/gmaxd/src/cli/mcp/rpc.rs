//! `serveStdio(createServer, {legacy: "serve"})` from
//! `@modelcontextprotocol/server` 2.4.0 (`src/server/serveStdio.ts`):
//! `StdioServerTransport`'s newline framing (`ReadBuffer`: `\r` stripped,
//! unparsable lines skipped), the strict JSON-RPC message shapes, the era
//! decision of the opening exchange (`classifyOpeningMessage`, a
//! `server/discover` probe that does not pin, the 2026-07-28 era's
//! entry-served `subscriptions/listen`), and the `Server`/`McpServer`
//! handlers for `initialize`, `ping`, `server/discover`, `tools/list` and
//! `tools/call`. Messages are answered as `JSON.stringify` writes them.
//!
//! Every other message is answered in arrival order on this thread; a
//! `tools/call` past its validation runs on a thread of its own, so calls
//! overlap and each is answered when it finishes, as `Protocol._onrequest`
//! (`core-internal/src/shared/protocol.ts`) starts every handler at once.
//! `notifications/cancelled` aborts a call (`Protocol._oncancel`): a wrapped
//! tool fails with the cancel's reason at its next check (`exec::Signal`),
//! and its progress and result are never written.

use super::era::{self, MODERN, SUBSCRIPTION_ID};
use super::exec::{Exec, Signal};
use super::{message, schema, tools};
use crate::cli::{out, repo_status, table};
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// `SUPPORTED_PROTOCOL_VERSIONS`' legacy subset, newest first.
const LEGACY_VERSIONS: [&str; 5] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];
const MAX_BUFFER: usize = 10 * 1024 * 1024;
/// `DEFAULT_MAX_SUBSCRIPTIONS` (`src/server/listenRouter.ts`).
const MAX_SUBSCRIPTIONS: usize = 1024;

/// `MCP_CORE_TOOLS`, in registration order for the core profile.
const CORE_TOOLS: [&str; 8] =
    ["semantic_search", "repo_status", "list_projects", "list_symbols", "extract_symbol", "code_skeleton", "trace_calls", "impact_analysis"];

const INSTRUCTIONS: &str = "Use repo_status for bounded current-repo setup/status, including unregistered roots; it does not open the index or start services. gmax is a local semantic code-search index over one or more projects. By default tools operate on the project at the server's working directory. If you are NOT inside a specific repo, or want a different one: call `list_projects` to see what's indexed, then pass `projects:\"name\"` (or `scope:\"all\"`) to `semantic_search`. When the working directory isn't an indexed project, `semantic_search` errors instead of searching everything implicitly. Prefer `semantic_search` (detail:'pointer') for discovery, then `extract_symbol`/`code_skeleton` to read, and `trace_calls`/`impact_analysis` for call-graph questions. ";
const INSTRUCTIONS_FULL: &str = "Use `peek_symbol` for compact reads, `find_tests` for test discovery, `audit` and experimental `surprising_connections` for orientation. ";
const INSTRUCTIONS_CORE: &str = "Core profile: use list_symbols for symbol discovery. ";
const INSTRUCTIONS_END: &str =
    "Index reads may acquire leases/start watching and write query logs. Tool profiles are fixed at startup; selecting another requires a client-owned reconnect.";

/// A tool handler: the parsed arguments and the request's signal
/// (`context.mcpReq.signal`) to the `tools/call` result.
pub(super) type Answer = fn(&str, &Map<String, Value>, &Signal) -> Value;

pub(super) struct Server {
    tools: Vec<Value>,
    instructions: Option<String>,
    name: &'static str,
    version: &'static str,
    max_buffer: usize,
    /// `onerror`: the main server prints transport errors, the bridge drops them.
    report_errors: bool,
    /// A handler that answers every listed tool (the bridge's).
    answer: Option<Answer>,
    /// `mcp.ts` closes the connection on SIGINT and SIGTERM; the bridge sets
    /// no handler.
    exits_on_signal: bool,
}

impl Server {
    /// `createServer()` with its own name and tools and no instructions, as
    /// the document-search bridge builds it (`document-search.ts`).
    pub(super) fn bridge(name: &'static str, version: &'static str, tools: Vec<Value>, max_buffer: usize, answer: Answer) -> Server {
        Server { tools, instructions: None, name, version, max_buffer, report_errors: false, answer: Some(answer), exits_on_signal: false }
    }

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
        Server { tools, instructions: Some(instructions), name: "gmax", version: table::version(), max_buffer: MAX_BUFFER, report_errors: true, answer: None, exits_on_signal: true }
    }
}


impl Server {
    /// The `serverInfo` both eras name.
    fn info(&self) -> Value {
        json!({"name": self.name, "version": self.version})
    }

    /// `onerror`, as `console.error("[MCP] Transport error:", error)` prints it.
    fn report(&self, text: &str) {
        if self.report_errors {
            out::stderr(&format!("[ERROR] [MCP] Transport error: {text}\n"));
        }
    }
}

pub(super) fn write(msg: &Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(format!("{}\n", out::json_stringify(msg)).as_bytes());
    let _ = stdout.flush();
}

/// `write`, unless the request was cancelled first: the flag is read under
/// the stdout lock, so a cancel either precedes the line or follows it.
pub(super) fn write_unless(msg: &Value, cancelled: &AtomicBool) {
    let mut stdout = std::io::stdout().lock();
    if cancelled.load(Ordering::SeqCst) {
        return;
    }
    let _ = stdout.write_all(format!("{}\n", out::json_stringify(msg)).as_bytes());
    let _ = stdout.flush();
}

fn error(id: &Value, code: i64, message: &str) {
    write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
}

fn error_data(id: &Value, code: i64, message: &str, data: Value) {
    write(&json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}}));
}

/// `UnsupportedProtocolVersionError({supported, requested})`.
fn unsupported(id: &Value, requested: &str) {
    error_data(id, -32022, &format!("Unsupported protocol version: {requested}"), json!({"supported": [MODERN], "requested": requested}));
}

/// A zod `invalid_type` issue as `JSON.stringify(issues, null, 2)` shows it.
pub(super) fn type_issue(expected: &str, path: &[&str], got: Option<&Value>) -> Value {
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
    matches!((ty, v), ("string", Some(Value::String(_))) | ("object" | "record", Some(Value::Object(_))))
}

/// The strict `JSONRPCMessageSchema` union: `Some((id, method))` for a
/// request or notification (`id` null), `None` for a response or an
/// invalid message.
fn classify(v: &Value) -> Option<(Value, String, Option<Value>)> {
    message::call(v)
}

/// `serveStdio`: read until stdin closes, then exit 0 as `exit()` does,
/// without waiting for a running call (its handler is aborted).
pub fn serve(core: bool) -> i32 {
    serve_as(Server::new(core))
}

pub(super) fn serve_as(server: Server) -> i32 {
    let server = Arc::new(server);
    let in_flight: InFlight = Arc::default();
    let (events, inbox) = mpsc::channel();
    if server.exits_on_signal {
        on_signal(events.clone());
    }
    let max_buffer = server.max_buffer;
    std::thread::spawn(move || read_stdin(max_buffer, &events));
    let mut conn = Conn { server, era: Era::Opening, listens: vec![], in_flight, queued: vec![] };
    while let Ok(event) = inbox.recv() {
        match event {
            Input::Chunk => conn.start_calls(),
            Input::Line(line) => {
                let text = String::from_utf8_lossy(&line);
                let text = text.strip_suffix('\r').unwrap_or(&text);
                if let Some(v) = message::parse(text) {
                    conn.on_message(&v);
                }
            }
            Input::Overflow => {
                conn.server.report(&format!("Error: ReadBuffer exceeded maximum size of {} bytes", conn.server.max_buffer));
                conn.abort_all();
                // `wire.onclose`: the transport is closed and nothing more is
                // read or written; the process lives until stdin stops.
                while let Ok(event) = inbox.recv() {
                    if matches!(event, Input::End | Input::Signal) {
                        break;
                    }
                }
                return 0;
            }
            Input::End => return 0,
            Input::Signal => {
                conn.close_listens();
                return 0;
            }
        }
    }
    0
}

/// What the reader and the signal thread hand the main loop.
enum Input {
    /// A line without its `\n`.
    Line(Vec<u8>),
    /// `ReadBuffer.append` threw: the transport closes.
    Overflow,
    /// stdin ended, or a closed transport's paused stdin stopped reading.
    End,
    Signal,
    /// Every line of one chunk was sent.
    Chunk,
}

/// libuv's read size: each `read` is one `'data'` chunk.
const CHUNK: usize = 64 * 1024;
/// `process.stdin`'s `readableHighWaterMark`.
const HIGH_WATER_MARK: usize = 64 * 1024;

/// `StdioServerTransport._ondata` with `ReadBuffer.append`'s check
/// (`core-internal/src/shared/stdio.ts`): a chunk that takes the unconsumed
/// buffer past `max_buffer` is dropped with it, before any line in it is
/// read. The transport then pauses stdin; Node's stream keeps reading into
/// its own buffer until it holds its high-water mark, then stops, and the
/// process exits with nothing left to wait on.
fn read_stdin(max_buffer: usize, events: &mpsc::Sender<Input>) {
    let mut stdin = std::io::stdin().lock();
    let mut chunk = vec![0; CHUNK];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match stdin.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if pending.len() + n > max_buffer {
            let _ = events.send(Input::Overflow);
            let mut paused = 0;
            while paused < HIGH_WATER_MARK {
                match stdin.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => paused += n,
                }
            }
            break;
        }
        let mut start = 0;
        let mut from = pending.len();
        pending.extend_from_slice(&chunk[..n]);
        while let Some(i) = pending[from..].iter().position(|&b| b == b'\n') {
            let end = from + i;
            if events.send(Input::Line(pending[start..end].to_vec())).is_err() {
                return;
            }
            start = end + 1;
            from = start;
        }
        pending.drain(..start);
        if events.send(Input::Chunk).is_err() {
            return;
        }
    }
    let _ = events.send(Input::End);
}

/// `process.on("SIGINT" | "SIGTERM", exit)` (`src/commands/mcp.ts`): the
/// first of either becomes an event. The handlers are installed before
/// this returns; the bridge installs none, so a signal ends it as Node's.
fn on_signal(events: mpsc::Sender<Input>) {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    let (int, term) = rt.block_on(async { (signal(SignalKind::interrupt()), signal(SignalKind::terminate())) });
    let (Ok(mut int), Ok(mut term)) = (int, term) else { return };
    std::thread::spawn(move || {
        rt.block_on(async {
            tokio::select! {
                _ = int.recv() => {}
                _ = term.recv() => {}
            }
        });
        let _ = events.send(Input::Signal);
    });
}

/// The entry's state: `opening`, `probe` (a `server/discover` answered, the
/// era not pinned), or pinned to one era.
#[derive(Clone, Copy, PartialEq)]
enum Era {
    Opening,
    Probe,
    Legacy,
    Modern,
}

/// The calls whose handler has not finished.
type InFlight = Arc<Mutex<Vec<Running>>>;

/// A running handler's `AbortController`. `_requestHandlerAbortControllers`
/// is a map by request id, so a later call with the same id takes the
/// entry, and a cancel naming that id reaches only the later call.
struct Running {
    id: Value,
    signal: Arc<Signal>,
    current: bool,
}

/// A validated `tools/call` for its handler's thread.
struct Job {
    id: Value,
    name: String,
    args: Map<String, Value>,
    token: Option<Value>,
    cancelled: Arc<Signal>,
    modern: bool,
}

struct Conn {
    server: Arc<Server>,
    era: Era,
    /// The active `subscriptions/listen` ids (`StdioListenRouter`).
    listens: Vec<Value>,
    in_flight: InFlight,
    /// Validated calls waiting for the end of their chunk.
    queued: Vec<Job>,
}

impl Conn {
    /// `closeAll` on a signal (`serveStdio.ts`): every active listen ends
    /// with its graceful-close result (`StdioListenRouter.teardownAll`),
    /// then the instance closes and aborts its handlers.
    fn close_listens(&self) {
        let _stdout = std::io::stdout().lock();
        for id in &self.listens {
            let result = json!({"resultType": "complete", "_meta": {SUBSCRIPTION_ID: id}});
            write(&json!({"jsonrpc": "2.0", "id": id, "result": era::stamp("subscriptions/listen", result, self.server.info())}));
        }
        self.abort_all();
    }

    /// `Protocol._onclose` (`core-internal/src/shared/protocol.ts`): every
    /// running handler is aborted with `SdkError("Connection closed")`, so
    /// nothing more of it is written; a call whose id a later one took is
    /// aborted too, as the closed transport drops what it sends. Aborted
    /// under the stdout lock, so a line a call is writing finishes first.
    fn abort_all(&self) {
        let _stdout = std::io::stdout().lock();
        let reason = json!("Connection closed");
        for running in self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            running.signal.abort(Some(&reason));
        }
    }

    /// `processMessage`, after the transport's parse.
    fn on_message(&mut self, v: &Value) {
        if let Some(issues) = era::bad_progress_token(v) {
            return self.server.report(&issues);
        }
        match classify(v) {
            Some((id, method, params)) => {
                let id = (!id.is_null()).then_some(id);
                match self.era {
                    Era::Legacy => self.deliver(id.as_ref(), &method, params, false),
                    Era::Modern => self.modern(id.as_ref(), &method, params),
                    Era::Opening | Era::Probe => self.opening(id.as_ref(), &method, params),
                }
            }
            None => match message::issues(v) {
                Some(issues) => self.server.report(&issues),
                None if matches!(self.era, Era::Opening | Era::Probe) => {
                    self.server.report("Error: Discarded a JSON-RPC response received before the connection negotiated an era")
                }
                None => {}
            },
        }
    }

    /// The negotiation window: `classifyOpeningMessage` and its arms.
    fn opening(&mut self, id: Option<&Value>, method: &str, params: Option<Value>) {
        let p = params.as_ref();
        if (method == "initialize" && !era::valid_modern_claim(p)) || !era::has_claim(p) {
            // A probe instance is discarded; a legacy one serves the rest.
            self.era = Era::Legacy;
            return self.deliver(id, method, params, false);
        }
        if let Some((key, problem)) = era::meta_of(p).and_then(|m| era::envelope_issues(m).into_iter().next()) {
            let detail = format!("Invalid _meta envelope for protocol revision 2026-07-28: {key}: {problem}");
            return match id {
                Some(id) => error_data(id, -32602, &detail, json!({"envelope": {"key": key, "problem": problem}})),
                None => self.server.report(&format!("Error: Discarded a notification with a malformed envelope: {detail}")),
            };
        }
        let version = era::claim_version(p).unwrap_or("unknown");
        if version != MODERN {
            return match id {
                Some(id) => {
                    self.server.report(&format!("ProtocolError: Unsupported protocol version: {version}"));
                    unsupported(id, version)
                }
                None => self.server.report(&format!("Error: Discarded a notification claiming unsupported protocol revision {version}")),
            };
        }
        if id.is_some() && method == "server/discover" {
            if self.era == Era::Opening {
                self.era = Era::Probe;
            }
            return self.deliver_modern(id, method, params);
        }
        if self.era == Era::Probe && id.is_none() {
            return self.deliver_modern(id, method, params);
        }
        self.era = Era::Modern;
        if !self.try_listen(id, method, params.as_ref()) {
            self.deliver_modern(id, method, params);
        }
    }

    /// A modern-pinned connection: a late legacy handshake is refused, and
    /// listen traffic is served before the instance sees it.
    fn modern(&mut self, id: Option<&Value>, method: &str, params: Option<Value>) {
        if let Some(id) = id
            && method == "initialize"
            && !era::valid_modern_claim(params.as_ref())
        {
            return self.reject_legacy(id, params.as_ref());
        }
        if !self.try_listen(id, method, params.as_ref()) {
            self.deliver_modern(id, method, params);
        }
    }

    /// `answerLegacyRejection` with `modernOnlyStrictRejection`'s
    /// `modern-only-missing-envelope` cell.
    fn reject_legacy(&self, id: &Value, params: Option<&Value>) {
        let requested = params.and_then(|p| p.get("protocolVersion")).and_then(Value::as_str);
        let (message, data) = match requested {
            Some(v) => (format!("Unsupported protocol version: {v}"), json!({"supported": [MODERN], "requested": v})),
            None => ("Unsupported protocol version: the request did not name a protocol version".to_string(), json!({"supported": [MODERN]})),
        };
        self.server.report(&format!("Error: Rejected 2025-era request on a modern-only stdio connection (modern-only-missing-envelope): {message}"));
        error_data(id, -32022, &message, data);
    }

    /// `tryServeListen`: a listen request, or a cancel naming an active
    /// listen, which ends it with nothing written.
    fn try_listen(&mut self, id: Option<&Value>, method: &str, params: Option<&Value>) -> bool {
        match id {
            Some(id) if method == "subscriptions/listen" => {
                self.listen(id, params);
                true
            }
            None if method == "notifications/cancelled" => {
                let Some(cancelled) = params.and_then(|p| p.get("requestId")) else { return false };
                let Some(i) = self.listens.iter().position(|l| l == cancelled) else { return false };
                self.listens.remove(i);
                true
            }
            _ => false,
        }
    }

    /// The listen request's envelope rung, then `StdioListenRouter.serve`.
    fn listen(&mut self, id: &Value, params: Option<&Value>) {
        let issue = if era::has_claim(params) {
            era::meta_of(params).and_then(|m| era::envelope_issues(m).into_iter().next())
        } else {
            Some(("_meta".to_string(), "the per-request envelope is required on protocol revision 2026-07-28".to_string()))
        };
        if let Some((key, problem)) = issue {
            return error(id, -32602, &format!("Invalid _meta envelope: {key}: {problem}"));
        }
        let version = era::claim_version(params).unwrap_or("unknown");
        if version != MODERN {
            return unsupported(id, version);
        }
        if self.listens.len() >= MAX_SUBSCRIPTIONS {
            return error(id, -32603, "Subscription limit reached");
        }
        let Some(honored) = era::listen_filter(params) else {
            return error(id, -32602, "Invalid params: 'notifications' is required and must be a valid SubscriptionFilter");
        };
        if !self.listens.contains(id) {
            self.listens.push(id.clone());
        }
        write(&json!({"jsonrpc": "2.0", "method": "notifications/subscriptions/acknowledged",
            "params": {"notifications": honored, "_meta": {SUBSCRIPTION_ID: id}}}));
    }

    /// The modern instance's `_onrequest`: the era gate and handler lookup
    /// (-32601) before the envelope (-32602), then the lifted request.
    fn deliver_modern(&mut self, id: Option<&Value>, method: &str, params: Option<Value>) {
        let Some(id) = id else { return self.deliver(None, method, params, true) };
        if !matches!(method, "server/discover" | "tools/list" | "tools/call") {
            return error(id, -32601, "Method not found");
        }
        if let Some(message) = era::inbound_envelope_error(params.as_ref()) {
            return error(id, -32602, &message);
        }
        self.deliver(Some(id), method, era::lift(params), true);
    }

    /// The pinned instance's dispatch; a notification only matters as a
    /// cancel.
    fn deliver(&mut self, id: Option<&Value>, method: &str, params: Option<Value>, modern: bool) {
        match id {
            Some(id) => self.request(id, method, params, modern),
            None if method == "notifications/cancelled" => {
                let Some(cancelled) = params.as_ref().and_then(|p| p.get("requestId")) else { return };
                // A `reason` that is not a string fails the notification's
                // schema, and the SDK drops it without a word.
                let reason = params.as_ref().and_then(|p| p.get("reason"));
                if reason.is_some_and(|r| !r.is_string()) {
                    return;
                }
                for running in self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                    if running.current && running.id == *cancelled {
                        running.signal.abort(reason);
                    }
                }
            }
            None => {}
        }
    }

    fn result(&self, id: &Value, method: &str, r: Value, modern: bool) {
        let r = if modern { era::stamp(method, r, self.server.info()) } else { r };
        write(&json!({"result": r, "jsonrpc": "2.0", "id": id}));
    }

    fn request(&mut self, id: &Value, method: &str, params: Option<Value>, modern: bool) {
        let server = self.server.clone();
        let p = params.as_ref().and_then(Value::as_object);
        if matches!(method, "initialize" | "ping" | "tools/list" | "tools/call") || (modern && method == "server/discover") {
            self.supersede(id);
        }
        match method {
            "initialize" => {
                let mut issues = vec![];
                if let Some(p) = p {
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
                } else {
                    issues.push(type_issue("object", &["params"], None));
                }
                if !issues.is_empty() {
                    return error(id, -32603, &dump(&issues));
                }
                let asked = p.and_then(|p| p.get("protocolVersion")).and_then(Value::as_str).unwrap_or("");
                let version = if LEGACY_VERSIONS.contains(&asked) { asked } else { LEGACY_VERSIONS[0] };
                let mut answer =
                    json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": true}}, "serverInfo": server.info()});
                if let Some(text) = &server.instructions {
                    answer["instructions"] = json!(text);
                }
                self.result(id, method, answer, modern);
            }
            "ping" => self.result(id, method, json!({}), modern),
            "server/discover" if modern => {
                let mut answer = json!({"supportedVersions": [MODERN], "capabilities": {"tools": {"listChanged": true}}});
                if let Some(text) = &server.instructions {
                    answer["instructions"] = json!(text);
                }
                self.result(id, method, answer, modern);
            }
            "tools/list" => {
                if let Some(c) = p.and_then(|p| p.get("cursor")).filter(|c| !c.is_string()) {
                    return error(id, -32603, &dump(&[type_issue("string", &["params", "cursor"], Some(c))]));
                }
                self.result(id, method, json!({"tools": server.tools}), modern);
            }
            "tools/call" => self.call(id, p, modern),
            _ => error(id, -32601, "Method not found"),
        }
    }

    /// `McpServer`'s `tools/call` up to the handler: the request shape, the
    /// tool, its arguments; the handler itself runs on the worker.
    fn call(&mut self, id: &Value, p: Option<&Map<String, Value>>, modern: bool) {
        let invalid = |issue: Value| error(id, -32602, &format!("Invalid tools/call request: {}", dump(&[issue])));
        let Some(p) = p else { return invalid(type_issue("object", &["params"], None)) };
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            return invalid(type_issue("string", &["params", "name"], p.get("name")));
        };
        if let Some(a) = p.get("arguments").filter(|a| !a.is_object()) {
            return invalid(type_issue("record", &["params", "arguments"], Some(a)));
        }
        let Some(tool) = self.server.tools.iter().find(|t| t["name"] == name) else {
            return error(id, -32602, &format!("Tool {name} not found"));
        };
        let empty = Map::new();
        let args = p.get("arguments").and_then(Value::as_object).unwrap_or(&empty);
        let args = match schema::parse_args(&tool["inputSchema"], args) {
            Ok(a) => a,
            Err(issues) => {
                let text = format!("Input validation error: Invalid arguments for tool {name}: {issues}");
                return self.result(id, "tools/call", tool_error(&text), modern);
            }
        };
        if self.server.answer.is_none() && name != "repo_status" && !tools::PORTED.contains(&name) {
            let text = format!("gmax: {name} is not ported to the Rust MCP server yet; unset GMAX_RUST_MCP to use Node's");
            return self.result(id, "tools/call", tool_error(&text), modern);
        }
        let cancelled = Arc::<Signal>::default();
        let running = Running { id: id.clone(), signal: cancelled.clone(), current: true };
        self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).push(running);
        let token = p.get("_meta").and_then(|m| m.get("progressToken")).cloned();
        self.queued.push(Job { id: id.clone(), name: name.to_string(), args, token, cancelled, modern });
    }

    /// `_requestHandlerAbortControllers.set(request.id, ...)` for a request
    /// that reaches a handler: a running call with the same id is no longer
    /// the one a cancel names.
    fn supersede(&self, id: &Value) {
        for running in self.in_flight.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
            if running.id == *id {
                running.current = false;
            }
        }
    }

    /// `Protocol._onrequest` starts a handler a microtask after its message,
    /// once the rest of its `'data'` chunk is handled: a cancel sent in the
    /// same chunk as its call aborts it before it starts. Each handler then
    /// runs beside the others.
    fn start_calls(&mut self) {
        for job in self.queued.drain(..) {
            let (server, in_flight) = (self.server.clone(), self.in_flight.clone());
            std::thread::spawn(move || run(&server, &in_flight, job));
        }
    }
}

/// One call's handler, its result written unless it was cancelled
/// meanwhile. A call cancelled before it starts still runs, as Node's
/// handler does: a wrapped tool to its first check, the bridge's tools to
/// their first daemon command, `repo_status` (no signal) to its end.
fn run(server: &Server, in_flight: &Mutex<Vec<Running>>, job: Job) {
    let aborted = &job.cancelled.aborted;
    let r = if let Some(answer) = server.answer {
        answer(&job.name, &job.args, &job.cancelled)
    } else if job.name == "repo_status" {
        repo_status_tool(&job.args)
    } else {
        tools::call(&job.name, job.args, &Exec::new(job.token, job.cancelled.clone()))
    };
    let r = if job.modern { era::stamp("tools/call", r, server.info()) } else { r };
    write_unless(&json!({"result": r, "jsonrpc": "2.0", "id": job.id}), aborted);
    in_flight.lock().unwrap_or_else(|e| e.into_inner()).retain(|running| !Arc::ptr_eq(&running.signal, &job.cancelled));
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
