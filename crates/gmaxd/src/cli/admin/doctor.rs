//! `gmax doctor` (`src/commands/doctor.ts`): installation, model, sandbox
//! and index health, with `--fix` remediation. `--torn-store` is
//! `torn_store.rs`. An optimize `--fix` sends to a daemon that is not there
//! runs in-process, as Node's does: full-table maintenance is contained, so
//! it records the containment receipt and reports a skipped compaction.
use super::globalcfg::read_global_config;
use crate::cli::footer::truthy;
use crate::cli::home::{cwd, global_root, shared_root};
use crate::cli::ipc;
use crate::cli::out::{js_number, locale_int, to_fixed};
use crate::cli::parse::Invocation;
use crate::cli::project::{find_project_root, list_projects};
use crate::cli::store_access::{LEASE_DENIED_MESSAGE, SOCKET_DENIED_MESSAGE, daemon_bypassed, js_string};
use crate::generation::registry::ProjectEntry;
use crate::generation::{CHUNKER_VERSION, ModelTier, ProjectStatus, State, model_tier, project_embedding_status};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const FRAGMENT_COMPACT_THRESHOLD: u64 = 400;
const VERSION_PRUNE_THRESHOLD: usize = 2000;
const STALE_TEMP_FILE_AGE_MS: f64 = 60.0 * 60.0 * 1000.0;
const COLBERT_MODEL: &str = crate::embed::COLBERT_MODEL;

/// `CHUNKER_VERSION_HISTORY` (`src/config.ts`).
const CHUNKER_HISTORY: &[(u32, &str, &str)] = &[
    (2, "breaking", "sub-chunk symbol scoping; graph overcounted callers before this."),
    (3, "additive", "type-position edges; dead/trace miss type-only callers until reindex."),
    (4, "additive", "member-call edges recorded separately (obj.method()); substrate for receiver-aware call resolution, no query effect until reindex."),
    (5, "additive", "decorated TS/TSX classes expose method chunks and symbols, including method decorators; reindex to recover missing methods."),
    (6, "additive", "chunk boundaries follow headings, blank lines and line content, so an edit re-embeds only nearby chunks; until a reindex, the first edit to each file re-embeds all of it."),
    (7, "breaking", "Swift parses with tree-sitter-swift 0.7.4 and every parse in a long-lived process matches a first parse; U+FEFF and U+0085 split as the model's tokenizer splits them; Rust type references omit a chunk's own generic parameters and Scala files with XML literals parse. Every file re-embeds once during the in-place migration."),
];

/// Lines bound for stdout.
struct Out;

impl Out {
    fn line(&mut self, s: impl AsRef<str>) {
        crate::cli::out::log(s.as_ref());
    }
}

fn on(inv: &Invocation, name: &str) -> bool {
    truthy(inv.opts.get(name))
}

/// The `doctor` action.
pub fn run(inv: &Invocation) -> i32 {
    let fix = on(inv, "fix");
    let agent = on(inv, "agent");
    if on(inv, "tornStore") {
        return super::torn_store::run(fix, agent);
    }
    if fix && let Some(denied) = crate::meta::store_mutation_denied_reason() {
        crate::cli::out::error(&format!("gmax doctor --fix refused: {denied}; preserving containment"));
        return 2;
    }
    doctor(&mut Out, fix, agent)
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n', '\t'], " ")
}

/// The body; the exit code.
fn doctor(out: &mut Out, fix: bool, agent: bool) -> i32 {
    let mut code = 0;
    if !agent {
        out.line("gmax Doctor\n");
    }

    let status = ipc::send(&json!({"cmd": "status"}), None);
    if status["ok"] == json!(true) && status["service"]["mode"] == json!("paused") {
        let reason = match status["service"].get("reason") {
            Some(v) if !v.is_null() => one_line(&js_string(v)),
            _ => "read-only service requested".into(),
        };
        out.line(if agent {
            format!("daemon_service\tmode=paused\treads=bounded\treason={reason}")
        } else {
            format!("WARN  Daemon available for bounded reads; indexing and embeddings paused: {reason}")
        });
        out.line(if agent { "index_diagnostics\tskipped=paused_service" } else { "INFO  Native index diagnostics skipped while heavy work is paused" });
        return 2;
    }

    if let Some(blocked) = ipc::daemon_start_denied_reason() {
        let reason = one_line(&blocked);
        out.line(if agent { format!("daemon_startup\tblocked=true\treason={reason}") } else { format!("FAIL  Daemon startup blocked: {reason}") });
        code = 2;
    }

    let root = global_root().to_string_lossy().into_owned();
    let models = shared_root().join("models").to_string_lossy().into_owned();
    let grammars = shared_root().join("grammars").to_string_lossy().into_owned();
    if !agent {
        for (name, p) in [("Root", &root), ("Models", &models), ("Grammars", &grammars)] {
            let symbol = if Path::new(p).exists() { "ok" } else { "MISSING" };
            out.line(format!("{symbol}  {name}: {p}"));
        }
    }

    let config = read_global_config();
    let config_map = config.to_map();
    let tier_name = config.get("modelTier").map(js_string).unwrap_or_else(|| "undefined".into());
    let tier: &ModelTier = match model_tier(&tier_name) {
        Some(t) => t,
        None => {
            out.line(format!("WARN  Unknown model tier '{tier_name}', falling back to 'small'"));
            model_tier("small").expect("the small tier exists")
        }
    };
    let embed_mode = config.get("embedMode").map(js_string).unwrap_or_else(|| "undefined".into());
    let embed_model: Value = if config.get("embedMode") == Some(&json!("gpu")) {
        match config.get("mlxModel") {
            Some(v) if !v.is_null() => v.clone(),
            _ => json!(tier.mlx_model),
        }
    } else {
        json!(tier.onnx_model)
    };
    let embed_model_text = js_string(&embed_model);

    if !agent {
        out.line(format!("\nEmbed mode: {embed_mode} | Model tier: {tier_name} ({}d)", tier.vector_dim));
        out.line(format!("Embed model: {embed_model_text}"));
        out.line(format!("ColBERT model: {COLBERT_MODEL}"));
        model_lines(out, &config_map, tier, &embed_model, &models);
    }

    let project_root = find_project_root(&cwd());
    let base = if project_root.is_empty() { cwd() } else { project_root };
    let home = crate::sys::host::home_dir();
    if let Some(sandbox) = check_claude_sandbox(&home, &base, &root) {
        if agent {
            out.line(&sandbox.agent_row);
        } else {
            out.line(format!("{}  {}", sandbox.symbol, sandbox.message));
            for line in &sandbox.details {
                out.line(format!("       {line}"));
            }
        }
    }

    if crate::walk::policy::ProjectFilePolicy::new(&base).root_opts_in("probe.pdf") {
        pdf_tool_lines(out, agent);
    }

    if let Err(msg) = index_health(out, fix, agent, &config_map, &root, &mut code) {
        if agent {
            out.line(format!("index_health\terror={}", msg.replace('\t', " ")));
        } else {
            out.line(format!("\nWARN  Could not check index health: {msg}"));
        }
    }

    if !agent {
        out.line(format!("\nSystem: {} {} | gmax: {}", platform(), arch(), crate::cli::table::version()));
        if let Some(payload) = crate::assets::current() {
            out.line(payload.installation().guidance());
            let ort = if payload.bundled_ort().is_some() { "bundled" } else { "system" };
            out.line(format!("Native assets: {} | ONNX Runtime: {ort}", payload.root.display()));
        }
    }
    code
}

/// The tools PDF indexing runs, for a project that opts in with `!*.pdf`:
/// every missing one is a line naming it and its package.
fn pdf_tool_lines(out: &mut Out, agent: bool) {
    let lines = crate::pdf::tool_lines();
    if agent {
        let problems: Vec<&String> = lines.iter().filter_map(|l| l.as_ref().err()).collect();
        if problems.is_empty() {
            out.line("pdf_tools\tready=true");
        }
        for problem in problems {
            out.line(format!("pdf_tools\tready=false\tproblem={}", one_line(problem)));
        }
        return;
    }
    out.line("\nPDF indexing (this project opts in with !*.pdf):");
    for line in lines {
        match line {
            Ok(ok) => out.line(format!("ok  {ok}")),
            Err(problem) => out.line(format!("WARN  {problem}")),
        }
    }
}

/// The human-only model, project and local-server lines.
fn model_lines(out: &mut Out, config: &Map<String, Value>, tier: &ModelTier, embed_model: &Value, models: &str) {
    let embed_text = js_string(embed_model);
    let (embed_up, embed_error) = match http("GET", 8100, "/health", None) {
        Ok(res) => match crate::cli::admin::jsobj::js_parse(&res.body) {
            Some(health) => {
                let up = res.ok() && health.get("status") == Some(&json!("ok")) && health.get("model") == Some(embed_model);
                let error = if res.ok() && health.get("model") != Some(embed_model) {
                    format!("wrong model {}; expected {embed_text}", super::js_str(health.get("model")))
                } else if res.ok() && health.get("status") != Some(&json!("ok")) {
                    "invalid health response".to_string()
                } else {
                    String::new()
                };
                (up, error)
            }
            None => (false, json_error(&res.body)),
        },
        Err(()) => (false, "fetch failed".to_string()),
    };

    let onnx_exists = |id: &str| id.split('/').fold(Path::new(models).to_path_buf(), |p, s| p.join(s)).exists();
    let embed_status = if config.get("embedMode") == Some(&json!("gpu")) {
        if embed_up {
            ("ok", format!("{embed_text}: serving via MLX (port 8100)"))
        } else if is_mlx_model_cached(&embed_text) {
            ("ok", format!("{embed_text}: cached (will load on next MLX start)"))
        } else {
            ("INFO", format!("{embed_text}: will download on first MLX start"))
        }
    } else {
        onnx_model_status(&embed_text, onnx_exists(&embed_text))
    };
    let colbert_status = onnx_model_status(COLBERT_MODEL, onnx_exists(COLBERT_MODEL));
    for (symbol, message) in [embed_status, colbert_status] {
        out.line(format!("{symbol}  {message}"));
    }

    out.line(format!("\nLocal Project: {}", cwd()));
    let project_root = find_project_root(&cwd());
    if !project_root.is_empty() {
        out.line(format!("ok  Project root: {project_root}"));
        out.line("    Centralized index at: ~/.gmax/lancedb/");
    } else {
        out.line("INFO  No index found in current directory (run 'gmax index' to create one)");
    }

    let running = if embed_up {
        "running (port 8100)".to_string()
    } else if embed_error.is_empty() {
        "not running".to_string()
    } else {
        format!("not running ({embed_error})")
    };
    out.line(format!("{}  MLX Embed: {running}", if embed_up { "ok" } else { "WARN" }));

    if embed_up {
        let start = Instant::now();
        match http("POST", 8100, "/embed", Some(r#"{"texts":["gmax health check"]}"#)) {
            Ok(res) => match crate::cli::admin::jsobj::js_parse(&res.body) {
                Some(data) => {
                    let dim = match data.get("vectors").and_then(|v| v.get(0)) {
                        Some(Value::Array(a)) => a.len() as u64,
                        Some(Value::String(s)) => s.encode_utf16().count() as u64,
                        _ => 0,
                    };
                    let ms = start.elapsed().as_millis();
                    let expected = if tier.vector_dim == 0 { 384 } else { tier.vector_dim };
                    if dim == expected {
                        out.line(format!("ok  Embedding: working ({dim}d, {ms}ms)"));
                    } else {
                        out.line(format!("FAIL  Embedding: wrong dimensions (got {dim}, expected {expected})"));
                    }
                }
                None => out.line(format!("FAIL  Embedding: test failed ({})", json_error(&res.body))),
            },
            Err(()) => out.line("FAIL  Embedding: test failed (fetch failed)"),
        }
    }

    let summarizer_up = http("GET", 8101, "/health", None).map(|r| r.ok()).unwrap_or(false);
    out.line(if summarizer_up { "ok  Summarizer: running (port 8101)" } else { "INFO  Summarizer: not running (opt-in)" });
}

/// `onnxModelStatus` (`lib/utils/doctor-status.ts`).
fn onnx_model_status(id: &str, exists: bool) -> (&'static str, String) {
    if exists { ("ok", format!("{id}: downloaded")) } else { ("WARN", format!("{id}: will download on first use")) }
}

/// `isMlxModelCached` (`lib/utils/mlx-hf-cache.ts`).
fn is_mlx_model_cached(model_id: &str) -> bool {
    let dir = shared_root().join("hf").join("hub").join(format!("models--{}", model_id.replace('/', "--"))).join("snapshots");
    std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false)
}

/// The message `res.json()` throws on a body that is not JSON (V8's
/// wording for the common cases).
fn json_error(body: &str) -> String {
    if body.is_empty() {
        return "Unexpected end of JSON input".into();
    }
    let first = body.chars().next().unwrap_or(' ');
    let shown: String = if body.chars().count() > 10 { format!("{}...", body.chars().take(10).collect::<String>()) } else { body.to_string() };
    format!("Unexpected token '{first}', \"{shown}\" is not valid JSON")
}

struct HttpResponse {
    status: u16,
    body: String,
}

impl HttpResponse {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// A `fetch` to `127.0.0.1:<port>`; `Err` where fetch rejects.
fn http(method: &str, port: u16, path: &str, body: Option<&str>) -> Result<HttpResponse, ()> {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|_| ())?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(300)));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: */*\r\n");
    if let Some(b) = body {
        req.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    req.push_str(body.unwrap_or(""));
    s.write_all(req.as_bytes()).map_err(|_| ())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|_| ())?;
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(())?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut payload = raw[split + 4..].to_vec();
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or(())?;
    if head.lines().any(|l| l.to_ascii_lowercase().replace(' ', "") == "transfer-encoding:chunked") {
        payload = dechunk(&payload);
    }
    Ok(HttpResponse { status, body: String::from_utf8_lossy(&payload).into_owned() })
}

fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = data.windows(2).position(|w| w == b"\r\n") {
        let size_text = String::from_utf8_lossy(&data[..eol]);
        let Ok(size) = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16) else { break };
        data = &data[eol + 2..];
        if size == 0 || data.len() < size {
            out.extend_from_slice(&data[..size.min(data.len())]);
            break;
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or(&[]);
    }
    out
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    }
}

// --- Claude Code sandbox --------------------------------------------------

struct SandboxCheck {
    symbol: &'static str,
    message: String,
    details: Vec<String>,
    agent_row: String,
}

struct Scope {
    path: String,
    sandbox: Option<Map<String, Value>>,
    unreadable: bool,
}

fn as_object(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

/// `tildify`.
fn tildify(p: &str, home: &str) -> String {
    if p == home || p.starts_with(&format!("{home}/")) { format!("~{}", &p[home.len()..]) } else { p.to_string() }
}

/// The leading `$HOME`/`${HOME}` of `HOME_VAR`, whole segment only.
fn strip_home_var(p: &str) -> Option<&str> {
    let rest = p.strip_prefix('$')?;
    let open = rest.strip_prefix('{');
    for after in [open, Some(rest)].into_iter().flatten() {
        let Some(tail) = after.strip_prefix("HOME") else { continue };
        for t in [tail.strip_prefix('}'), Some(tail)].into_iter().flatten() {
            if t.is_empty() || t.starts_with('/') {
                return Some(t);
            }
        }
    }
    None
}

/// `expandSettingsPath`.
fn expand_settings_path(entry: &str, home: &str, base: &str) -> String {
    let mut p = entry.trim().to_string();
    if p == "~" {
        p = home.to_string();
    } else if let Some(rest) = p.strip_prefix("~/") {
        p = crate::walk::node_path::join(home, rest);
    } else if let Some(rest) = strip_home_var(&p) {
        p = format!("{home}{rest}");
    }
    if crate::paths::windows() {
        use crate::paths::win32;
        return if win32::is_absolute(&p) { win32::normalize(&p) } else { win32::resolve(&[base, &p], &crate::paths::cwd_string()) };
    }
    if p.starts_with('/') {
        crate::walk::node_path::join("/", &p)
    } else {
        let joined = crate::walk::node_path::join(base, &p);
        let trimmed = joined.trim_end_matches('/');
        if trimmed.is_empty() { "/".into() } else { trimmed.to_string() }
    }
}

/// `globToRegExp(pattern).test(target)`.
fn glob_matches(pattern: &str, target: &str) -> bool {
    let mut re = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '*' {
            if chars.peek() == Some(&'*') {
                chars.next();
                re.push_str(".*");
            } else {
                re.push_str("[^/]*");
            }
        } else {
            re.push_str(&regex::escape(&ch.to_string()));
        }
    }
    re.push('$');
    regex::Regex::new(&re).map(|r| r.is_match(target)).unwrap_or(false)
}

/// `stripGlobSuffix`.
fn strip_glob_suffix(p: &str) -> &str {
    for suffix in ["/**/*", "/**", "/*"] {
        if let Some(s) = p.strip_suffix(suffix) {
            return s;
        }
    }
    p
}

/// `coversPath`.
fn covers_path(entry: &str, target: &str) -> bool {
    let normalized = entry.trim_end_matches('/');
    target == normalized || target.starts_with(&format!("{normalized}/"))
}

/// `entryAllows`.
fn entry_allows(entry: &Value, target: &str, home: &str, base: &str) -> bool {
    let Some(e) = entry.as_str().filter(|s| !s.trim().is_empty()) else { return false };
    let expanded = expand_settings_path(e, home, base);
    if expanded.contains('*') {
        return glob_matches(&expanded, target) || covers_path(strip_glob_suffix(&expanded), target);
    }
    covers_path(&expanded, target)
}

/// `checkClaudeSandbox`: whether a sandboxed Claude Code shell reaches the
/// daemon socket and can write the store; `None` with no settings at all.
fn check_claude_sandbox(home: &str, project_root: &str, store_dir: &str) -> Option<SandboxCheck> {
    let socket_path = global_root().join("daemon.sock").to_string_lossy().into_owned();
    let files = [
        crate::walk::node_path::join(home, ".claude/settings.json"),
        crate::walk::node_path::join(home, ".claude/settings.local.json"),
        crate::walk::node_path::join(project_root, ".claude/settings.json"),
        crate::walk::node_path::join(project_root, ".claude/settings.local.json"),
    ];
    let mut scopes = Vec::new();
    for file in files {
        let Ok(raw) = std::fs::read(&file) else { continue };
        match crate::cli::admin::jsobj::js_parse(&String::from_utf8_lossy(&raw)) {
            Some(v) => scopes.push(Scope { sandbox: as_object(as_object(Some(&v)).and_then(|o| o.get("sandbox"))).cloned(), path: file, unreadable: false }),
            None => scopes.push(Scope { path: file, sandbox: None, unreadable: true }),
        }
    }
    if scopes.is_empty() {
        return None;
    }
    let unreadable: Vec<String> = scopes.iter().filter(|s| s.unreadable).map(|s| tildify(&s.path, home)).collect();

    let (mut present, mut enabled, mut all_sockets) = (false, true, false);
    let (mut sockets, mut writes): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    let mut source: Option<String> = None;
    for scope in &scopes {
        let Some(sandbox) = &scope.sandbox else { continue };
        present = true;
        source = Some(scope.path.clone());
        if let Some(Value::Bool(b)) = sandbox.get("enabled") {
            enabled = *b;
        }
        if let Some(network) = as_object(sandbox.get("network")) {
            if let Some(Value::Bool(b)) = network.get("allowAllUnixSockets") {
                all_sockets = *b;
            }
            if let Some(Value::Array(a)) = network.get("allowUnixSockets") {
                sockets = a.clone();
            }
        }
        if let Some(Value::Array(a)) = as_object(sandbox.get("filesystem")).and_then(|f| f.get("allowWrite")) {
            writes = a.clone();
        }
    }
    let parse_note: Vec<String> =
        if unreadable.is_empty() { vec![] } else { vec![format!("could not parse {} — checked the remaining scopes only", unreadable.join(", "))] };

    if !present || !enabled {
        if !present && !unreadable.is_empty() {
            return Some(SandboxCheck {
                symbol: "INFO",
                message: format!("Claude Code sandbox: {}", parse_note[0]),
                details: vec![],
                agent_row: "claude_sandbox\tenabled=unknown".into(),
            });
        }
        return Some(SandboxCheck {
            symbol: "ok",
            message: if present { "Claude Code sandbox: disabled in settings" } else { "Claude Code sandbox: not enabled" }.into(),
            details: parse_note,
            agent_row: "claude_sandbox\tenabled=false".into(),
        });
    }

    let socket_allowed = all_sockets || sockets.iter().any(|e| entry_allows(e, &socket_path, home, project_root));
    let write_allowed = writes.iter().any(|e| entry_allows(e, store_dir, home, project_root));
    let agent_row = [
        "claude_sandbox".to_string(),
        "enabled=true".into(),
        format!("socket={}", if socket_allowed { if all_sockets { "all" } else { "allowed" } } else { "blocked" }),
        format!("write={}", if write_allowed { "allowed" } else { "blocked" }),
        format!("source={}", source.as_deref().unwrap_or("none")),
    ]
    .join("\t");
    let store_tilde = tildify(store_dir, home);

    if socket_allowed && write_allowed {
        let reach = if all_sockets { "reachable (all Unix sockets allowed)" } else { "allowed" };
        return Some(SandboxCheck {
            symbol: "ok",
            message: format!("Claude Code sandbox: enabled; daemon socket {reach} and {store_tilde} writable"),
            details: parse_note,
            agent_row,
        });
    }

    let mut blocked = vec![];
    if !socket_allowed {
        blocked.push("the daemon socket".to_string());
    }
    if !write_allowed {
        blocked.push(format!("writes to {store_tilde}"));
    }
    let linux = cfg!(target_os = "linux");
    let mut details = parse_note;
    if !socket_allowed {
        details.push(SOCKET_DENIED_MESSAGE.into());
        if linux {
            details.push("on Linux the per-socket list does not exist — use \"allowAllUnixSockets\": true".into());
        }
    }
    if !write_allowed {
        details.push(LEASE_DENIED_MESSAGE.into());
        details.push("the write allowance only matters with no daemon running; with one up every read command goes over the socket".into());
    }
    let mut keys = vec![];
    if !socket_allowed {
        keys.push(if linux { "  \"network\": { \"allowAllUnixSockets\": true }" } else { "  \"network\": { \"allowUnixSockets\": [\"~/.gmax/daemon.sock\"] }" });
    }
    if !write_allowed {
        keys.push("  \"filesystem\": { \"allowWrite\": [\"~/.gmax\"] }");
    }
    let target = source.unwrap_or_else(|| crate::walk::node_path::join(home, ".claude/settings.json"));
    details.push(format!("add to {} (gmax doctor --fix never edits Claude Code settings):", tildify(&target, home)));
    details.push("\"sandbox\": {".into());
    for (i, line) in keys.iter().enumerate() {
        details.push(if i < keys.len() - 1 { format!("{line},") } else { line.to_string() });
    }
    details.push("}".into());
    Some(SandboxCheck {
        symbol: "WARN",
        message: format!("Claude Code sandbox: enabled, but {} {} blocked", blocked.join(" and "), if blocked.len() > 1 { "are" } else { "is" }),
        details,
        agent_row,
    })
}

// --- Index health -----------------------------------------------------------

/// `formatSize`.
fn format_size(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{} B", js_number(bytes))
    } else if bytes < 1024.0 * 1024.0 {
        format!("{} KB", to_fixed(bytes / 1024.0, 1))
    } else if bytes < 1024.0 * 1024.0 * 1024.0 {
        format!("{} MB", to_fixed(bytes / (1024.0 * 1024.0), 1))
    } else {
        format!("{} GB", to_fixed(bytes / (1024.0 * 1024.0 * 1024.0), 1))
    }
}

/// `getDirectorySize`: symlinks followed; the first unreadable entry ends
/// that directory's sum.
fn directory_size(dir: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    for entry in entries {
        let Ok(entry) = entry else { break };
        let Ok(meta) = std::fs::metadata(entry.path()) else { break };
        total += if meta.is_dir() { directory_size(&entry.path()) } else { meta.len() };
    }
    total
}

/// `Number.parseFloat(process.env[name] ?? fallback)`, kept when finite and
/// positive, in GiB.
pub(super) fn gb_env_bytes(name: &str, fallback: f64) -> f64 {
    let raw = std::env::var(name).unwrap_or_default();
    let t = raw.trim_start();
    let parsed = (1..=t.len()).rev().filter(|&n| t.is_char_boundary(n)).find_map(|n| t[..n].parse::<f64>().ok().filter(|_| !t[..n].contains(['e', 'E']) || t[..n].ends_with(|c: char| c.is_ascii_digit())));
    let gb = match (std::env::var(name).is_ok(), parsed) {
        (false, _) => fallback,
        (true, Some(g)) if g.is_finite() && g > 0.0 => g,
        _ => fallback,
    };
    gb * 1024.0 * 1024.0 * 1024.0
}

/// `fs.statfsSync(dir)`: `bavail * bsize`.
#[cfg(windows)]
fn available_bytes(dir: &str) -> Option<f64> {
    crate::sys::host::disk_available(Path::new(dir)).ok().map(|b| b as f64)
}

/// `fs.statfsSync(dir)`: `bavail * bsize`.
#[cfg(unix)]
fn available_bytes(dir: &str) -> Option<f64> {
    let c = std::ffi::CString::new(dir).ok()?;
    // SAFETY: statfs fills `buf` for a NUL-terminated path; the result is checked.
    unsafe {
        let mut buf: libc::statfs = std::mem::zeroed();
        if libc::statfs(c.as_ptr(), &mut buf) != 0 {
            return None;
        }
        Some(buf.f_bavail as f64 * buf.f_bsize as f64)
    }
}

/// One abandoned `.tmp*` scratch file (`StaleTempFile`).
pub struct StaleTemp {
    pub path: std::path::PathBuf,
    pub size: u64,
}

/// `findStaleLanceTempFiles` (`lib/store/vector-db.ts`).
pub fn find_stale_temp_files(lancedb_dir: &str) -> Vec<StaleTemp> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
    let cutoff = now - STALE_TEMP_FILE_AGE_MS;
    let mut found = vec![];
    let Ok(tables) = std::fs::read_dir(lancedb_dir) else { return found };
    for table in tables.flatten() {
        let name = table.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".lance") {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(crate::walk::node_path::join(lancedb_dir, &format!("{name}/data"))) else { continue };
        for e in entries.flatten() {
            if !e.file_name().to_string_lossy().starts_with(".tmp") {
                continue;
            }
            let Ok(meta) = std::fs::metadata(e.path()) else { continue };
            let mtime = meta.modified().ok().and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0);
            if !meta.is_file() || mtime > cutoff {
                continue;
            }
            found.push(StaleTemp { path: e.path(), size: meta.len() });
        }
    }
    found
}

/// `classifyRoot` (`lib/utils/root-availability.ts`).
fn classify_root(root: &str) -> &'static str {
    if std::fs::metadata(root).is_ok() {
        return "present";
    }
    let containers = [("/Volumes", 1), ("/run/media", 2), ("/media", 2), ("/mnt", 1), ("/net", 1)];
    let Some((prefix, depth)) =
        containers.iter().filter(|(p, _)| root == *p || root.starts_with(&format!("{p}/"))).max_by_key(|(p, _)| p.len())
    else {
        return "missing";
    };
    let rest: Vec<&str> = root[prefix.len()..].split('/').filter(|s| !s.is_empty()).collect();
    if rest.len() < *depth {
        return "missing";
    }
    let mount = format!("{prefix}/{}", rest[..*depth].join("/"));
    if std::fs::metadata(mount).is_ok() { "missing" } else { "unavailable" }
}

/// `describeChunkerGap`: (from, severity, notes) for an index behind the
/// current chunker.
fn chunker_gap(indexed: Option<f64>) -> Option<(f64, &'static str, Vec<&'static str>)> {
    let from = indexed.unwrap_or(1.0);
    if from >= CHUNKER_VERSION as f64 {
        return None;
    }
    let missed: Vec<_> = CHUNKER_HISTORY.iter().filter(|(v, _, _)| *v as f64 > from && *v <= CHUNKER_VERSION).collect();
    let severity = if missed.iter().any(|(_, s, _)| *s == "breaking") { "breaking" } else { "additive" };
    Some((from, severity, missed.iter().map(|(_, _, n)| *n).collect()))
}

fn display_name(p: &ProjectEntry) -> String {
    if p.name.is_empty() { super::basename(&p.root) } else { p.name.clone() }
}

/// What the store reads produce.
struct StoreFacts {
    total: u64,
    physical_dim: Option<i32>,
    with_summary: Option<u64>,
    logical: u64,
    fragments: u64,
    small: u64,
    versions: usize,
    ann_present: bool,
    ann: Option<(u64, u64, Option<String>)>,
    coherence: Vec<String>,
}

/// The store reads under a shared lease: the table, its stats and, for the
/// human view, each indexed project's cache coherence line. `Err` keeps
/// what was gathered before the failure so the coverage line still prints.
fn read_store(lancedb: &str, agent: bool, projects: &[ProjectEntry]) -> Result<StoreFacts, (Option<(u64, u64)>, String)> {
    use crate::lease::{Options, StoreLease};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| (None, e.to_string()))?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb).role("gmax")).map_err(|e| (None, e.to_string()))?;
    let mut coverage = None;
    let result = rt.block_on(async {
        let db = crate::write::table::WriteTable::connect(lancedb).await?;
        let table = db.ensure_table().await?;
        let total = table.count_rows(None).await? as u64;
        let schema = table.schema().await?;
        let physical_dim = schema.field_with_name("vector").ok().and_then(|f| match f.data_type() {
            arrow_schema::DataType::FixedSizeList(_, n) => Some(*n),
            _ => None,
        });
        let with_summary = if !agent && total > 0 { Some(table.count_rows(Some("length(summary) > 5".into())).await? as u64) } else { None };
        coverage = with_summary.map(|n| (n, total));
        let stats = table.stats().await?;
        let versions = table.list_versions().await?.len();
        let indices = table.list_indices().await?;
        let vector_index = indices.iter().find(|i| i.name == "vector_idx" || i.columns.iter().any(|c| c == "vector"));
        let ann = match vector_index {
            Some(i) => table.index_stats(&i.name).await.ok().flatten().map(|s| {
                (s.num_indexed_rows as u64, s.num_unindexed_rows as u64, s.distance_type.map(|d| format!("{d:?}").to_lowercase()))
            }),
            None => None,
        };
        let mut coherence = vec![];
        if !agent && !projects.is_empty() {
            coherence = coherence_lines(&db, projects).await;
        }
        anyhow::Ok(StoreFacts {
            total,
            physical_dim,
            with_summary,
            logical: stats.total_bytes as u64,
            fragments: stats.fragment_stats.num_fragments as u64,
            small: stats.fragment_stats.num_small_fragments as u64,
            versions,
            ann_present: vector_index.is_some(),
            ann,
            coherence,
        })
    });
    let _ = lease.release();
    result.map_err(|e| (coverage, e.to_string()))
}

/// The Cache Coherence lines; a failure ends them where it happened.
async fn coherence_lines(db: &crate::write::table::WriteTable, projects: &[ProjectEntry]) -> Vec<String> {
    use crate::meta::coherence::{Reconciliation, reconcile_meta_entry};
    let mut lines = vec![];
    let lmdb = global_root().join("cache").join("meta.lmdb");
    if let Some(parent) = lmdb.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mc) = crate::meta::MetaCache::open(&lmdb, false) else { return lines };
    for project in projects.iter().filter(|p| p.status.as_deref() == Some("indexed")) {
        let prefix = if project.root.ends_with('/') { project.root.clone() } else { format!("{}/", project.root) };
        let Ok(cached) = mc.keys_with_prefix(&prefix) else { break };
        let cached: std::collections::HashSet<String> = cached.into_iter().collect();
        let Ok(vectors) = crate::index::sync::distinct_paths_for_prefix(db, &prefix).await else { break };
        let (mut pending, mut legacy) = (0, 0);
        for path in &cached {
            let entry = mc.get(path).ok().flatten();
            match reconcile_meta_entry(path, entry.as_ref(), vectors.contains(path), None) {
                Reconciliation::Reprocess { .. } => pending += 1,
                Reconciliation::Stamp(_) => legacy += 1,
                Reconciliation::Current => {}
            }
        }
        pending += vectors.iter().filter(|v| !cached.contains(*v)).count();
        if !cached.is_empty() || !vectors.is_empty() {
            let status = if pending == 0 { "ok" } else { "WARN" };
            lines.push(format!(
                "{status}  {}: {} vector-backed / {} cached; {pending} pending reconciliation, {legacy} legacy metadata",
                display_name(project),
                vectors.len(),
                cached.len()
            ));
        }
    }
    lines
}

/// `parseLock`: the pid line and the start time line.
fn parse_lock(path: &Path) -> (Option<i64>, Option<String>) {
    let Ok(text) = std::fs::read_to_string(path) else { return (None, None) };
    let text = text.trim();
    let mut lines = text.split('\n');
    (parse_int(lines.next().unwrap_or("")), lines.next().map(str::to_string))
}

/// `Number.parseInt(s, 10)` when finite.
fn parse_int(s: &str) -> Option<i64> {
    let t = s.trim_start();
    let (sign, digits) = match t.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    let n: String = digits.chars().take_while(char::is_ascii_digit).collect();
    n.parse::<i64>().ok().map(|v| sign * v)
}

/// `isProcessAlive`.
fn is_process_alive(pid: Option<i64>) -> bool {
    let Some(pid) = pid.filter(|p| *p > 0) else { return false };
    match crate::sys::process::kill(pid as i32, 0) {
        Ok(()) => true,
        Err(e) => !crate::sys::process::no_such_process(&e),
    }
}

fn status_of(p: &ProjectEntry, config: &Map<String, Value>) -> Result<ProjectStatus, String> {
    project_embedding_status(Some(p), config).map_err(|e| e.to_string())
}

/// The Index Health section and `--fix`.
fn index_health(out: &mut Out, fix: bool, agent: bool, config: &Map<String, Value>, root: &str, code: &mut i32) -> Result<(), String> {
    let lancedb = crate::walk::node_path::join(root, "lancedb");
    // Node lists the registry after the store reads, so a store failure is
    // the one reported and a registry failure follows the coverage line.
    let listed = list_projects().map_err(|e| e.to_string());
    let facts = match read_store(&lancedb, agent, listed.as_deref().unwrap_or(&[])) {
        Ok(f) => f,
        Err((coverage, msg)) => {
            if let Some((n, total)) = coverage {
                summary_coverage_line(out, n, total);
            }
            return Err(msg);
        }
    };
    let projects = match listed {
        Ok(p) => p,
        Err(msg) => {
            if let Some(n) = facts.with_summary.filter(|_| !agent) {
                summary_coverage_line(out, n, facts.total);
            } else if !agent && facts.total == 0 {
                out.line("INFO  No indexed chunks yet");
            }
            return Err(msg);
        }
    };
    let schema_gap = facts.physical_dim.filter(|d| config.get("vectorDim").and_then(Value::as_f64) != Some(*d as f64));
    let config_dim = super::js_str(config.get("vectorDim"));

    if !agent {
        if let Some(n) = facts.with_summary {
            summary_coverage_line(out, n, facts.total);
        } else if facts.total == 0 {
            out.line("INFO  No indexed chunks yet");
        }
    }

    let disk_size = directory_size(Path::new(&lancedb)) as f64;
    let logical = facts.logical as f64;
    let lock_path = Path::new(root).join("LOCK");
    let mut lock_status = "none".to_string();
    let mut stale_lock = false;
    if lock_path.exists() {
        let (pid, started) = parse_lock(&lock_path);
        let pid_text = pid.map(|p| p.to_string()).unwrap_or_else(|| "null".into());
        if is_process_alive(pid) {
            lock_status = format!("active (PID {pid_text})");
        } else {
            let at = started.filter(|s| !s.is_empty()).map(|s| format!(" @ {s}")).unwrap_or_default();
            lock_status = format!("stale (PID {pid_text}{at})");
            stale_lock = true;
        }
    }
    let daemon_up = ipc::is_running(Some(2000));

    let mut orphaned = vec![];
    let mut unavailable = vec![];
    for p in &projects {
        match classify_root(&p.root) {
            "missing" => orphaned.push(p.root.clone()),
            "unavailable" => unavailable.push(p.root.clone()),
            _ => {}
        }
    }

    let stale_temps = find_stale_temp_files(&lancedb);
    let stale_temp_bytes: u64 = stale_temps.iter().map(|f| f.size).sum();
    let reclaimable = (disk_size - stale_temp_bytes as f64).max(0.0);
    let bloat = if logical > 0.0 { reclaimable / logical } else { 0.0 };
    let needs_optimize = bloat > 2.0 || facts.small > FRAGMENT_COMPACT_THRESHOLD || facts.versions > VERSION_PRUNE_THRESHOLD;

    let (avail, disk_level) = match available_bytes(&lancedb) {
        Some(a) if a < gb_env_bytes("GMAX_DISK_CRITICAL_GB", 5.0) => (a, "CRITICAL"),
        Some(a) if a < gb_env_bytes("GMAX_DISK_LOW_GB", 20.0) => (a, "LOW"),
        Some(a) => (a, "ok"),
        None => (0.0, "ok"),
    };

    let indexed: Vec<&ProjectEntry> = projects.iter().filter(|p| p.status.as_deref() == Some("indexed")).collect();
    let mut statuses: HashMap<String, ProjectStatus> = HashMap::new();
    for p in &projects {
        if p.status.as_deref() == Some("indexed") {
            statuses.insert(p.root.clone(), status_of(p, config)?);
        }
    }
    let state_of = |p: &ProjectEntry| statuses.get(&p.root).map(|s| s.state);
    let migrating: Vec<&ProjectEntry> = indexed.iter().copied().filter(|p| state_of(p) == Some(State::Migrating)).collect();
    let stale_chunker: Vec<&ProjectEntry> = indexed
        .iter()
        .copied()
        .filter(|p| p.chunker_version.unwrap_or(1.0) < CHUNKER_VERSION as f64 && !migrating.iter().any(|m| std::ptr::eq(*m, *p)))
        .collect();
    let mut progress: HashMap<String, Value> = HashMap::new();
    if daemon_up && !migrating.is_empty() {
        let ping = ipc::send(&json!({"cmd": "ping"}), None);
        if let Some(entries) = ping.get("embeddingMigrations").and_then(Value::as_array) {
            for e in entries {
                progress.insert(e.get("root").map(js_string).unwrap_or_else(|| "undefined".into()), e.clone());
            }
        }
    }
    // `{ done, left }` when the daemon reported a count; `None` is undefined.
    let counts = |root: &str| -> Option<(Option<Value>, Option<Value>)> {
        let e = progress.get(root)?;
        if e.get("filesDone") == Some(&Value::Null) {
            return None;
        }
        Some((e.get("filesDone").cloned(), e.get("filesLeft").cloned()))
    };
    let stale_embedding: Vec<&ProjectEntry> = indexed.iter().copied().filter(|p| state_of(p) == Some(State::Stale)).collect();
    let mut legacy_count = 0;
    for p in &projects {
        let state = match statuses.get(&p.root) {
            Some(s) => s.state,
            None => status_of(p, config)?.state,
        };
        if state == State::Legacy {
            legacy_count += 1;
        }
    }

    if agent {
        let ann = facts.ann.as_ref();
        let fields = [
            "index_health".to_string(),
            format!("rows={}", facts.total),
            format!("logical={}", format_size(logical)),
            format!("disk={}", format_size(disk_size)),
            format!("free={}", format_size(avail)),
            format!("disk_pressure={disk_level}"),
            format!("fragments={}", facts.fragments),
            format!("small={}", facts.small),
            format!("versions={}", facts.versions),
            format!("lock={}", lock_status.split(' ').next().unwrap_or("")),
            format!("daemon={}", if daemon_up { "running" } else { "stopped" }),
            format!("orphaned={}", orphaned.len()),
            format!("offline={}", unavailable.len()),
            format!("stale_temp={}", stale_temps.len()),
            format!("stale_temp_bytes={stale_temp_bytes}"),
            format!("stale_chunker={}", stale_chunker.len()),
            format!("migrating_embedding={}", migrating.len()),
            format!("stale_embedding={}", stale_embedding.len()),
            format!("legacy_embedding={legacy_count}"),
            format!("schema_dim={}", facts.physical_dim.map(|d| d.to_string()).unwrap_or_else(|| "none".into())),
            format!("schema_dim_ok={}", if schema_gap.is_some() { "false" } else { "true" }),
            format!("ann_index={}", if facts.ann_present { "present" } else { "absent" }),
            format!("ann_indexed={}", ann.map(|a| a.0).unwrap_or(0)),
            format!("ann_unindexed={}", ann.map(|a| a.1).unwrap_or(0)),
            format!("ann_metric={}", ann.and_then(|a| a.2.clone()).unwrap_or_else(|| "none".into())),
        ];
        out.line(fields.join("\t"));
        if let Some(d) = schema_gap {
            out.line(format!("schema_dim_mismatch\ttable_dim={d}\tcurrent_dim={config_dim}\tfix=gmax repair --rebuild"));
        }
        for p in &stale_chunker {
            let Some((from, severity, notes)) = chunker_gap(p.chunker_version) else { continue };
            out.line(format!(
                "stale_chunker_project\tname={}\tindexed_v={}\tcurrent_v={CHUNKER_VERSION}\tseverity={severity}\tnote={}\tfix=gmax index --reset (in {})",
                display_name(p),
                js_number(from),
                notes.join("; "),
                p.root
            ));
        }
        for p in &migrating {
            let c = counts(&p.root);
            let unknown = |v: Option<&Value>| match v {
                Some(v) if !v.is_null() => js_string(v),
                _ => "unknown".into(),
            };
            out.line(format!(
                "migrating_embedding_project\tname={}\tfiles_done={}\tfiles_left={}\tsearch=partial\tfix=none (the daemon re-embeds each file while the project is watched)",
                display_name(p),
                unknown(c.as_ref().and_then(|c| c.0.as_ref())),
                unknown(c.as_ref().and_then(|c| c.1.as_ref()))
            ));
        }
        for p in &stale_embedding {
            let s = &statuses[&p.root];
            let Some(built) = &s.built else { continue };
            out.line(format!(
                "stale_embedding_project\tname={}\tindexed_model={}\tcurrent_model={}\tindexed_dim={}\tcurrent_dim={}\tindexed_fingerprint={}\tcurrent_fingerprint={}\tseverity=breaking\tfix=gmax repair --rebuild",
                display_name(p),
                built.identity.tier,
                s.configured.identity.tier,
                js_number(built.identity.vector_dim),
                js_number(s.configured.identity.vector_dim),
                built.fingerprint,
                s.configured.fingerprint
            ));
        }
        if legacy_count > 0 {
            out.line(format!("legacy_embedding\tcount={legacy_count}\tstate=compatible_inferred\tfix=gmax index"));
        }
    } else {
        out.line("\nIndex Health\n");
        if let Some(d) = schema_gap {
            out.line(format!("FAIL  Schema: vector table is {d}d, config expects {config_dim}d"));
            out.line("       run 'gmax repair --rebuild' to rebuild the whole corpus");
        } else if let Some(d) = facts.physical_dim.filter(|d| *d != 0) {
            out.line(format!("ok  Schema: vector table is {d}d"));
        }
        match &facts.ann {
            Some((indexed_rows, unindexed, metric)) => out.line(format!(
                "ok  ANN: {} indexed, {} unindexed, metric={}",
                locale_int(*indexed_rows as i64),
                locale_int(*unindexed as i64),
                metric.as_deref().unwrap_or("unknown")
            )),
            None => out.line("INFO  ANN: vector index not built (set GMAX_ANN=1)"),
        }
        if disk_level != "ok" {
            out.line(format!("WARN  Disk: {} available ({disk_level})", format_size(avail)));
        } else {
            out.line(format!("ok  Disk: {} available", format_size(avail)));
        }
        let storage = format!("{} rows, {} logical, {} disk", locale_int(facts.total as i64), format_size(logical), format_size(disk_size));
        if bloat > 2.0 {
            out.line(format!("WARN  Storage: {storage} ({}x — orphaned files)", to_fixed(bloat, 1)));
        } else {
            out.line(format!("ok  Storage: {storage}"));
        }
        if !stale_temps.is_empty() {
            out.line(format!(
                "WARN  Abandoned temp files: {} ({}) — leftover from interrupted compaction, run with --fix",
                stale_temps.len(),
                format_size(stale_temp_bytes as f64)
            ));
        }
        if facts.small > FRAGMENT_COMPACT_THRESHOLD {
            out.line(format!("WARN  Fragments: {} total, {} small — needs compaction", facts.fragments, facts.small));
        } else {
            out.line(format!("ok  Fragments: {} total, {} small", facts.fragments, facts.small));
        }
        if facts.versions > VERSION_PRUNE_THRESHOLD {
            out.line(format!("WARN  Versions: {} — pruning recommended", facts.versions));
        } else {
            out.line(format!("ok  Versions: {}", facts.versions));
        }
        if stale_lock {
            out.line(format!("WARN  Lock: {lock_status}"));
        } else {
            out.line(format!("ok  Lock: {lock_status}"));
        }
        out.line(format!("{}  Daemon: {}", if daemon_up { "ok" } else { "INFO" }, if daemon_up { "running" } else { "not running" }));

        if !stale_chunker.is_empty() {
            let any_breaking = stale_chunker.iter().any(|p| chunker_gap(p.chunker_version).map(|g| g.1) == Some("breaking"));
            out.line(format!(
                "{}  Stale chunker: {} project(s) indexed before chunker v{CHUNKER_VERSION} — run 'gmax doctor --fix' to reindex",
                if any_breaking { "WARN" } else { "INFO" },
                stale_chunker.len()
            ));
            for p in &stale_chunker {
                let Some((from, severity, notes)) = chunker_gap(p.chunker_version) else { continue };
                out.line(format!("       - {} (v{}→v{CHUNKER_VERSION}, {severity}): {}", display_name(p), js_number(from), notes.join(" ")));
                out.line(format!("         run 'gmax index --reset' in {}", p.root));
            }
        }
        if !migrating.is_empty() {
            out.line(format!(
                "INFO  Migrating embedding: {} project(s) moving to a new embedding generation in place; search stays up and is flagged partial until each finishes",
                migrating.len()
            ));
            for p in &migrating {
                let detail = match counts(&p.root) {
                    Some((done, left)) => format!("{} files done, {} left", super::js_str(done.as_ref()), super::js_str(left.as_ref())),
                    None if daemon_up => "counting files".into(),
                    None => "resumes when the daemon watches it".into(),
                };
                out.line(format!("       - {}: {detail}", display_name(p)));
            }
        }
        if !stale_embedding.is_empty() {
            out.line(format!(
                "WARN  Stale embedding: {} project(s) use a different embedding generation — run 'gmax repair --rebuild'",
                stale_embedding.len()
            ));
            for p in &stale_embedding {
                let s = &statuses[&p.root];
                let Some(built) = &s.built else { continue };
                out.line(format!(
                    "       - {} ({} {}d → {} {}d, breaking)",
                    display_name(p),
                    built.identity.tier,
                    js_number(built.identity.vector_dim),
                    s.configured.identity.tier,
                    js_number(s.configured.identity.vector_dim)
                ));
            }
        }
        if legacy_count > 0 {
            let noun = if legacy_count == 1 { "project" } else { "projects" };
            out.line(format!("INFO  Legacy embedding: {legacy_count} {noun} compatible but inferred; run 'gmax index' in each project to persist exact identity."));
        }
        if !unavailable.is_empty() {
            out.line(format!("INFO  Offline projects: {} (volume not mounted — kept, reconnect to resume)", unavailable.len()));
            for r in &unavailable {
                out.line(format!("       - {r}"));
            }
        }
        if !orphaned.is_empty() {
            out.line(format!("WARN  Orphaned projects: {} (directories no longer exist)", orphaned.len()));
            for r in &orphaned {
                out.line(format!("       - {r}"));
            }
        } else if !projects.is_empty() && unavailable.is_empty() {
            out.line(format!("ok  Projects: {} registered, all directories exist", projects.len()));
        }
        if !projects.is_empty() {
            out.line("\nCache Coherence\n");
            for line in &facts.coherence {
                out.line(line);
            }
        }
    }

    if !fix {
        return Ok(());
    }

    if !agent {
        out.line("\nAuto-fix\n");
    }
    let mut fixed = 0;
    if stale_lock {
        if let Err(e) = std::fs::remove_file(&lock_path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(super::node_fs_error(&e, "unlink", &lock_path.to_string_lossy(), None));
        }
        if !agent {
            out.line("ok  Removed stale lock");
        }
        fixed += 1;
    }
    if !stale_temps.is_empty() {
        let (mut removed, mut freed) = (0, 0u64);
        for f in find_stale_temp_files(&lancedb) {
            if std::fs::remove_file(&f.path).is_ok() {
                removed += 1;
                freed += f.size;
            }
        }
        if !agent {
            out.line(format!("ok  Removed {removed} abandoned temp file(s), freed {}", format_size(freed as f64)));
        }
        fixed += 1;
    }
    if needs_optimize {
        if !agent {
            out.line("...  Running optimize (compact + prune)...");
        }
        let response = ipc::send(&json!({"cmd": "optimize"}), Some(10 * 60 * 1000));
        let report = doctor_optimize(&response, &lancedb);
        out.line(format_doctor_optimize(&report, agent));
        if report.status == "completed" {
            fixed += 1;
        } else {
            *code = 1;
        }
    }
    if !orphaned.is_empty() {
        for r in &orphaned {
            let _ = crate::generation::registry::remove_project(&global_root(), r);
        }
        if !agent {
            out.line(format!("ok  Removed {} orphaned project(s) from registry", orphaned.len()));
        }
        fixed += 1;
    }
    if !stale_chunker.is_empty() {
        if !ipc::ensure_daemon_running().unwrap_or(false) {
            if !agent {
                out.line(if daemon_bypassed() {
                    "WARN  Stale chunker: GMAX_NO_DAEMON=1 is set, so gmax started no daemon or watcher; run 'gmax index --reset' per project".to_string()
                } else {
                    "WARN  Stale chunker: daemon not running — start it (gmax watch --daemon -b) or run 'gmax index --reset' per project".to_string()
                });
            }
        } else {
            for p in &stale_chunker {
                let name = display_name(p);
                if !agent {
                    out.line(format!("...  Reindexing {name} (--reset)..."));
                }
                let done = ipc::send_streaming(&json!({"cmd": "index", "root": p.root, "reset": true}), |_| {}, None)
                    .unwrap_or_else(|e| json!({"ok": false, "error": format!("Error: {e}")}));
                let degraded = done.get("degraded") == Some(&json!(true));
                if done["ok"] == json!(true) && !degraded {
                    let chunks = match done.get("indexed") {
                        Some(v) if !v.is_null() => js_string(v),
                        _ => "0".into(),
                    };
                    out.line(if agent { format!("stale_chunker_reindexed\tname={name}\tchunks={chunks}") } else { format!("ok  {name} reindexed ({chunks} chunks)") });
                    fixed += 1;
                } else if !agent {
                    let count = |k: &str| match done.get(k) {
                        Some(v) if !v.is_null() => js_string(v),
                        _ => "0".into(),
                    };
                    let reason = if degraded {
                        format!("{} scan errors, {} file failures", count("scanErrors"), count("failedFiles"))
                    } else {
                        super::js_str(done.get("error"))
                    };
                    out.line(format!("FAIL  {name}: reindex failed ({reason})"));
                }
            }
        }
    }
    if fixed == 0 && !needs_optimize && !agent {
        out.line("ok  Nothing to fix");
    }
    Ok(())
}

fn summary_coverage_line(out: &mut Out, with_summary: u64, total: u64) {
    if with_summary == 0 {
        out.line("INFO  Summary coverage: 0% (summarizer never enabled — opt-in)");
        return;
    }
    let pct = if total > 0 { (with_summary as f64 / total as f64 * 100.0 + 0.5).floor() } else { 0.0 };
    out.line(format!("{}  Summary coverage: {with_summary}/{total} ({}%)", if pct >= 90.0 { "ok" } else { "WARN" }, js_number(pct)));
}

/// `DoctorOptimizeReport`.
struct OptimizeReport {
    status: String,
    via: &'static str,
    reason: Option<String>,
    result: Option<Value>,
}

/// `parseCompactionResult`.
fn parse_compaction(v: Option<&Value>) -> Option<&Value> {
    let r = v.filter(|v| v.is_object())?;
    let finite = |k: &str| r.get(k).and_then(Value::as_f64).is_some_and(f64::is_finite);
    let status_ok = matches!(r.get("status").and_then(Value::as_str), Some("completed" | "skipped" | "failed"));
    let at_ok = r.get("at").and_then(Value::as_f64).is_some_and(|a| a.abs() <= 8.64e15);
    let reason_ok = matches!(r.get("reason"), None | Some(Value::String(_)));
    (status_ok && finite("at") && at_ok && finite("attempts") && finite("elapsedMs") && reason_ok).then_some(r)
}

/// `runDoctorOptimize` over the daemon's reply; with no daemon, the
/// in-process `VectorDB.optimize()` on `lancedb`.
fn doctor_optimize(response: &Value, lancedb: &str) -> OptimizeReport {
    let ok = response["ok"] == json!(true);
    if let Some(result) = parse_compaction(response.get("compaction")) {
        let status = result["status"].as_str().unwrap_or("").to_string();
        let reason = result.get("reason").and_then(Value::as_str).map(str::to_string).or_else(|| (!ok).then(|| super::js_str(response.get("error"))));
        return OptimizeReport {
            status: if !ok && status == "completed" { "failed".into() } else { status },
            via: "daemon",
            reason,
            result: Some(result.clone()),
        };
    }
    if ok {
        return OptimizeReport {
            status: "unverified".into(),
            via: "daemon",
            reason: Some("daemon did not report a compaction outcome; restart it with the current gmax version".into()),
            result: None,
        };
    }
    let reason = match response.get("error") {
        Some(v) if !v.is_null() => js_string(v),
        _ => "unknown failure".into(),
    };
    if reason == "ECONNREFUSED" || reason == "ENOENT" {
        let local = optimize_in_process(lancedb);
        return OptimizeReport {
            status: local["status"].as_str().unwrap_or("").to_string(),
            via: "in-process",
            reason: local.get("reason").and_then(Value::as_str).map(str::to_string),
            result: Some(local),
        };
    }
    OptimizeReport { status: if reason.contains("unknown command") { "skipped" } else { "failed" }.into(), via: "daemon", reason: Some(reason), result: None }
}

/// `VectorDB.optimize()` with full-table maintenance contained, as it
/// always is: the containment receipt and a skipped result, logged as
/// `recordSkippedCompaction` logs it.
fn optimize_in_process(lancedb: &str) -> Value {
    use crate::daemon::commands::projects::host;
    let reason = host::record_maintenance_containment(Path::new(lancedb));
    let result = host::skipped_compaction(&reason, crate::maint::host::now_ms());
    crate::cli::out::error(&format!("[vectordb] Compaction result: {}", crate::cli::out::json_stringify(&result)));
    result
}

/// `formatDoctorOptimize`.
fn format_doctor_optimize(report: &OptimizeReport, agent: bool) -> String {
    let reason = report.reason.as_ref().map(|r| {
        let flat = one_line(r);
        let units: Vec<u16> = flat.encode_utf16().take(512).collect();
        String::from_utf16_lossy(&units)
    });
    if agent {
        let mut fields = vec!["optimize".to_string(), format!("status={}", report.status), format!("via={}", report.via)];
        if let Some(r) = &report.result {
            fields.push(format!("attempts={}", super::js_str(r.get("attempts"))));
            fields.push(format!("elapsed_ms={}", super::js_str(r.get("elapsedMs"))));
            for (key, field) in [("bytesReclaimed", "bytes_reclaimed"), ("netBytesReclaimed", "net_bytes_reclaimed"), ("cleanupPasses", "cleanup_passes")] {
                if let Some(v) = r.get(key).filter(|v| v.is_number()) {
                    fields.push(format!("{field}={}", js_string(v)));
                }
            }
        }
        if let Some(r) = reason.filter(|r| !r.is_empty()) {
            fields.push(format!("reason={r}"));
        }
        return fields.join("\t");
    }
    if report.status == "completed" {
        return format!("ok  Optimize complete ({})", report.via);
    }
    let symbol = if report.status == "failed" { "FAIL" } else { "WARN" };
    format!("{symbol}  Optimize {} ({}): {}", report.status, report.via, reason.unwrap_or_else(|| "no outcome reported".into()))
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn settings_paths_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(expand_settings_path(r"C:\Users\me\.gmax\..\x", r"C:\Users\me", r"C:\p"), r"C:\Users\me\x");
            assert_eq!(expand_settings_path("sub/dir", r"C:\Users\me", r"C:\p"), r"C:\p\sub\dir");
        });
    }
}
