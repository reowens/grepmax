//! `plugins/grepmax/hooks/repo-status.js`: the current repo's index state
//! from metadata alone, a bounded daemon ping, and the session text. Shared
//! by `status`, `status --current` and the hooks.

use super::home::cwd;
use crate::walk::node_path;
use serde_json::{Map, Value, json};
use std::io::{Read, Write};
use crate::sys::ipc::Stream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_METADATA_BYTES: u64 = 1024 * 1024;

fn metadata_failure(error: &str) -> Value {
    if error == crate::storage::REFUSAL { json!("store_unavailable") } else { json!("metadata_unavailable") }
}

fn primary_home() -> String {
    node_path::join(&crate::sys::host::home_dir(), ".gmax")
}

fn env_set(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// `readJson(file)`: `Err((true, _))` for ENOENT, else `Err((false, message))`
/// with the message Node's throw carries.
fn read_json(file: &str) -> Result<Value, (bool, String)> {
    crate::storage::ordinary(file).map_err(|e| (false, e.to_string()))?;
    let mut f = std::fs::File::open(file).map_err(|e| (e.kind() == std::io::ErrorKind::NotFound, super::out::node_fs_error(&e, "open", file, None)))?;
    let md = f.metadata().map_err(|e| (false, super::out::node_fs_error(&e, "fstat", file, None)))?;
    if !md.is_file() || md.len() > MAX_METADATA_BYTES {
        return Err((false, "metadata unavailable".into()));
    }
    let mut buf = Vec::new();
    (&mut f).take(MAX_METADATA_BYTES + 1).read_to_end(&mut buf).map_err(|e| (false, super::out::node_fs_error(&e, "read", file, None)))?;
    if buf.len() as u64 > MAX_METADATA_BYTES {
        return Err((false, "metadata too large".into()));
    }
    let text = String::from_utf8_lossy(&buf);
    serde_json::from_str(&text).map_err(|_| (false, crate::js_json::parse_error(&text).unwrap_or_else(|| "Unexpected end of JSON input".into())))
}

pub fn canonical(dir: &str) -> String {
    node_path::realpath(dir).unwrap_or_else(|_| crate::paths::resolve(&super::home::cwd(), dir))
}

fn within(root: &str, dir: &str) -> bool {
    node_path::rel_inside(&node_path::relative(root, dir))
}

fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `repoRootFor(dir)`.
pub fn repo_root_for(dir: &str) -> String {
    let mut current = dir.to_string();
    loop {
        if Path::new(&node_path::join(&current, ".git")).exists() {
            return current;
        }
        let parent = node_path::dirname(&current);
        if parent == current {
            return dir.to_string();
        }
        current = parent;
    }
}

/// `selectedHome(cwd)`, with its throw's message.
pub fn selected_home(dir: &str) -> Result<String, String> {
    if let Some(h) = std::env::var("GMAX_HOME").ok().filter(|v| !v.is_empty()) {
        return Ok(crate::paths::resolve(&cwd(), &h));
    }
    let primary = primary_home();
    let routes = crate::storage::routes(&Path::new(&primary).join("stores.json")).map_err(|e| e.to_string())?;
    let mut matches: Vec<_> = routes.iter()
        .filter(|s| within(&canonical(&s.prefix), dir))
        .map(|s| (s.prefix.as_str(), s.home.as_str())).collect();
    matches.sort_by_key(|(p, _)| std::cmp::Reverse(canonical(p).encode_utf16().count()));
    Ok(matches.first().map(|(_, h)| h.to_string()).unwrap_or(primary))
}

fn settings_home() -> String {
    env_set("GMAX_HOME").map(|h| node_path::resolve(&h)).unwrap_or_else(primary_home)
}

fn read_house_rules() -> bool {
    if crate::storage::ordinary(settings_home()).is_err() { return false; }
    read_json(&node_path::join(&settings_home(), "config.json")).is_ok_and(|c| c.get("houseRules") == Some(&Value::Bool(true)))
}

const DECLINED_FILE: &str = "declined.json";

pub fn read_declined(home: &str) -> Vec<String> {
    read_json(&node_path::join(home, DECLINED_FILE))
        .ok()
        .and_then(|d| d.get("roots").and_then(Value::as_array).cloned())
        .map(|roots| roots.iter().filter_map(Value::as_str).filter(|r| node_path::is_absolute(r)).map(str::to_string).collect())
        .unwrap_or_default()
}

pub fn write_declined(home: &str, roots: &[String]) -> std::io::Result<()> {
    std::fs::create_dir_all(home)?;
    let file = node_path::join(home, DECLINED_FILE);
    let tmp = format!("{file}.{}.tmp", std::process::id());
    let body = super::json_pretty(&json!({ "roots": roots }));
    std::fs::File::create(&tmp)?.write_all(format!("{body}\n").as_bytes())?;
    std::fs::rename(tmp, file)
}

fn is_declined(home: &str, cwd: &str) -> bool {
    read_declined(home).iter().any(|r| within(&canonical(r), cwd))
}

fn valid_project(entry: &Value) -> bool {
    let Some(o) = entry.as_object() else { return false };
    let root_ok = o.get("root").and_then(Value::as_str).is_some_and(node_path::is_absolute);
    let status_ok = match o.get("status") {
        None => true,
        Some(Value::String(s)) => matches!(s.as_str(), "indexed" | "registered" | "pending" | "error"),
        Some(_) => false,
    };
    let chunks_ok = match o.get("chunkCount") {
        None => true,
        Some(v) => v.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0),
    };
    root_ok && status_ok && chunks_ok
}

/// `readRepoStatus(dir)`.
pub fn read_repo_status(dir: Option<&str>) -> Map<String, Value> {
    let cwd = canonical(&dir.map(str::to_string).unwrap_or_else(cwd));
    let mut r = Map::new();
    r.insert("schemaVersion".into(), json!(1));
    r.insert("cwd".into(), json!(cwd));
    r.insert("repoRoot".into(), json!(repo_root_for(&cwd)));
    r.insert("matchedRoot".into(), Value::Null);
    r.insert("indexState".into(), json!("unknown"));
    r.insert("source".into(), json!("registry"));
    r.insert("cachedChunks".into(), Value::Null);
    r.insert("storeHome".into(), Value::Null);
    r.insert("daemon".into(), json!({"state": "unobserved"}));
    r.insert("mcp".into(), json!("client_catalog_required"));
    r.insert("cliHint".into(), Value::Null);
    r.insert("declined".into(), json!(false));
    r.insert("houseRules".into(), json!(read_house_rules()));
    match std::fs::metadata(&cwd) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return r,
        Err(_) => {
            r.insert("indexState".into(), json!("metadata_unavailable"));
            return r;
        }
    }
    let home = match selected_home(&cwd) {
        Ok(home) => home,
        Err(error) => {
            r.insert("indexState".into(), metadata_failure(&error));
            return r;
        }
    };
    if crate::storage::ordinary(&home).is_err() {
        r.insert("indexState".into(), json!("store_unavailable"));
        return r;
    }
    r.insert("storeHome".into(), json!(home));
    if home != primary_home() && !Path::new(&home).exists() {
        r.insert("indexState".into(), json!("store_unavailable"));
        return r;
    }
    let projects = match read_json(&node_path::join(&home, "projects.json")) {
        Ok(v) => v,
        Err((true, _)) => {
            r.insert("indexState".into(), json!("not_registered"));
            r.insert("declined".into(), json!(is_declined(&home, &cwd)));
            return r;
        }
        Err((false, error)) => {
            r.insert("indexState".into(), metadata_failure(&error));
            return r;
        }
    };
    let Some(projects) = projects.as_array().filter(|a| a.iter().all(valid_project)) else {
        r.insert("indexState".into(), json!("metadata_unavailable"));
        return r;
    };
    let mut matches: Vec<&Value> = projects.iter().filter(|e| within(&canonical(e["root"].as_str().unwrap_or("")), &cwd)).collect();
    matches.sort_by_key(|e| std::cmp::Reverse(js_len(&canonical(e["root"].as_str().unwrap_or("")))));
    let Some(project) = matches.first() else {
        r.insert("indexState".into(), json!("not_registered"));
        r.insert("declined".into(), json!(is_declined(&home, &cwd)));
        return r;
    };
    let root = project["root"].as_str().unwrap_or("").to_string();
    r.insert("matchedRoot".into(), json!(root));
    let state = project.get("status").cloned().unwrap_or(json!("legacy_unknown"));
    r.insert("indexState".into(), state.clone());
    let chunks = project.get("chunkCount").cloned().unwrap_or(Value::Null);
    r.insert("cachedChunks".into(), chunks.clone());
    if state == json!("indexed") && chunks.as_f64() != Some(0.0) {
        r.insert("cliHint".into(), json!(format!("gmax \"<concept>\" --root '{}' --agent", root.replace('\'', "'\\''"))));
    }
    r
}

/// `probeDaemon(home, root)`: (state, migration).
fn probe_daemon(home: &str, root: &str) -> (&'static str, Option<Value>) {
    let deadline = Instant::now() + Duration::from_millis(400);
    let path = PathBuf::from(crate::sys::ipc::address_str(home));
    let mut socket = match Stream::connect(path) {
        Ok(s) => s,
        Err(e) => {
            return (
                match e.raw_os_error() {
                    Some(libc::ENOENT | libc::ECONNREFUSED) => "offline",
                    Some(libc::EACCES | libc::EPERM) => "denied",
                    _ => "unavailable",
                },
                None,
            );
        }
    };
    if socket.write_all(b"{\"cmd\":\"ping\"}\n").is_err() {
        return ("unavailable", None);
    }
    let mut buf: Vec<u8> = vec![];
    let mut chunk = [0u8; 16384];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return ("unavailable", None);
        }
        let _ = socket.set_read_timeout(Some(left));
        match socket.read(&mut chunk) {
            Ok(0) | Err(_) => return ("unavailable", None),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if js_len(&String::from_utf8_lossy(&buf)) > 16384 {
            return ("unavailable", None);
        }
        let Some(nl) = buf.iter().position(|&b| b == b'\n') else { continue };
        let Ok(resp) = serde_json::from_str::<Value>(&String::from_utf8_lossy(&buf[..nl])) else { return ("unavailable", None) };
        if resp.is_null() {
            return ("unavailable", None);
        }
        let migration = resp.get("embeddingMigrations").and_then(Value::as_array).and_then(|a| {
            a.iter().find(|e| e.get("root").and_then(Value::as_str) == Some(root)).map(|m| {
                let or_null = |k: &str| m.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
                json!({"filesDone": or_null("filesDone"), "filesLeft": or_null("filesLeft")})
            })
        });
        let truthy = |v: Option<&Value>| match v {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
            Some(Value::String(s)) => !s.is_empty(),
            _ => true,
        };
        let state = if !truthy(resp.get("ok")) {
            "unavailable"
        } else if resp.get("ready") == Some(&Value::Bool(false)) {
            "initializing"
        } else if resp.get("service").and_then(|s| s.get("mode")).and_then(Value::as_str) == Some("paused") {
            "paused"
        } else if resp.get("ready") == Some(&Value::Bool(true)) {
            "ready"
        } else {
            "legacy_unknown"
        };
        return (state, migration);
    }
}

/// `getRepoStatus(dir)`.
pub fn get_repo_status(dir: Option<&str>) -> Map<String, Value> {
    let mut status = read_repo_status(dir);
    let matched = status.get("matchedRoot").and_then(Value::as_str).map(str::to_string);
    let home = status.get("storeHome").and_then(Value::as_str).map(str::to_string);
    // A routed store is probed only when a daemon serves it (its socket
    // exists); one without, such as an external drive, stays `unobserved`.
    if let (Some(root), Some(home)) = (matched, home)
        && if home == primary_home() {
            env_set("GMAX_SECONDARY_STORE").is_none()
        } else {
            Path::new(&crate::sys::ipc::address_str(&home)).exists()
        }
    {
        let (state, migration) = probe_daemon(&home, &root);
        status.insert("daemon".into(), json!({"state": state}));
        if let Some(m) = migration {
            status.insert("embeddingMigration".into(), m);
        }
    }
    status
}

fn s<'a>(st: &'a Map<String, Value>, k: &str) -> &'a str {
    st.get(k).and_then(Value::as_str).unwrap_or("")
}

fn header(st: &Map<String, Value>) -> String {
    format!(
        "Gmax current repo: {}; index={}; matchedRoot={}; daemon={}.",
        super::out::json_stringify(st.get("repoRoot").unwrap_or(&Value::Null)),
        super::store_access::js_string(st.get("indexState").unwrap_or(&Value::Null)),
        super::out::json_stringify(st.get("matchedRoot").unwrap_or(&Value::Null)),
        daemon_state(st),
    )
}

fn daemon_state(st: &Map<String, Value>) -> &str {
    st.get("daemon").and_then(|d| d.get("state")).and_then(Value::as_str).unwrap_or("")
}

fn cached(st: &Map<String, Value>) -> String {
    match st.get("cachedChunks") {
        None | Some(Value::Null) => String::new(),
        Some(v) => format!(" ({} cached chunks)", super::store_access::js_string(v)),
    }
}

fn migration_line(st: &Map<String, Value>) -> String {
    let m = &st["embeddingMigration"];
    let counts = match (m.get("filesDone"), m.get("filesLeft")) {
        (Some(d), Some(l)) if !d.is_null() && !l.is_null() => {
            format!("{} files done, {} left", super::store_access::js_string(d), super::store_access::js_string(l))
        }
        _ => "counting files".into(),
    };
    format!("Index is migrating to a new embedding generation ({counts}); search answers from old and new rows and may be incomplete until it finishes.")
}

fn hint(st: &Map<String, Value>) -> Option<String> {
    st.get("cliHint").and_then(Value::as_str).map(|h| h.replacen("<concept>", "<question in plain words>", 1))
}

/// Which hook or reader the repo text is for. The hooks carry the status and
/// the MCP server instructions (which main sessions and subagents both get)
/// carry the semantic-index advice, so each agent reads each once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    /// `gmax status --current` and the `repo_status` tool: all of it.
    Full,
    /// SessionStart and CwdChanged (`{ session: true }`): no semantic-index advice.
    Session,
    /// A session with no person at it (`{ session: true, noPerson: true }`):
    /// `Session`, with the not-to-index line in place of the question.
    NoPersonSession,
    /// SubagentStart (`{ subagent: true }`): the status line alone, plus, for
    /// a repo with no index, the line telling it not to index.
    Subagent,
}

/// Claude Code names how a session was launched in `CLAUDE_CODE_ENTRYPOINT`,
/// which its hooks inherit: `sdk-cli` is the CLI run with no terminal (-p or
/// piped), so no person is there to answer. The Agent SDK's values (`sdk-ts`,
/// `sdk-py`) keep the question, because an SDK app can have a person at it,
/// and so does any other value, or none. `noPersonAt()`.
pub fn session_audience(entrypoint: Option<&str>) -> Audience {
    match entrypoint {
        Some("sdk-cli") => Audience::NoPersonSession,
        _ => Audience::Session,
    }
}

fn wants_hint(audience: Audience) -> bool {
    !matches!(audience, Audience::Session | Audience::NoPersonSession)
}

fn format_house_context(st: &Map<String, Value>, audience: Audience) -> String {
    let mut lines = vec![header(st)];
    match s(st, "indexState") {
        "not_registered" => lines.push("Gmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization.".into()),
        "registered" => lines.push("Registered without indexing. Do not run gmax index without explicit permission.".into()),
        "indexed" => lines.push(format!("Registry reports indexed{}.", cached(st))),
        _ => lines.push("Current-repo search readiness is unverified. Pending, error, offline and legacy/unknown metadata do not mean the repo is not set up.".into()),
    }
    lines.push("MCP attachment is client-owned: use a Gmax tool only if it is advertised in your actual tool catalog. This hook/CLI hint does not register an MCP server.".into());
    if st.contains_key("embeddingMigration") {
        lines.push(migration_line(st));
    }
    if matches!(daemon_state(st), "offline" | "paused" | "initializing") {
        lines.push("Daemon state does not establish query readiness. Do not start services or load models as part of discovery/status.".into());
    }
    if let Some(h) = hint(st).filter(|_| wants_hint(audience)) {
        lines.push(format!("This repo has a semantic index: for questions about where or how something happens when you do not know the exact name, run {h} first, then Read the file:line pointers it returns. Use Grep for exact names and rg for literal text/files. See the grepmax skill or gmax help-agent for result notation."));
    }
    lines.join("\n")
}

/// `formatRepoContext(status, { subagent, session, noPerson })`.
pub fn format_repo_context(st: &Map<String, Value>, audience: Audience) -> String {
    let house = st.get("houseRules") == Some(&Value::Bool(true));
    if audience == Audience::Subagent {
        let line = match (s(st, "indexState"), house) {
            ("not_registered", true) => "\nGmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization.",
            ("not_registered", false) => "\ngmax (search code by meaning) has not indexed this repo. Use Grep and rg here. Do not run gmax add: whether to index is the person's choice, asked in the main session.",
            _ => "",
        };
        return format!("{}{line}", header(st));
    }
    if house {
        return format_house_context(st, audience);
    }
    let mut lines = vec![header(st)];
    let root = format!("'{}'", s(st, "repoRoot").replace('\'', "'\\''"));
    match s(st, "indexState") {
        "not_registered" => {
            if st.get("declined") == Some(&Value::Bool(true)) {
                lines.push("gmax (search code by meaning) has not indexed this repo, and the person chose not to index it. Use Grep and rg. Do not offer to index it again unless they ask.".into());
            } else if audience == Audience::NoPersonSession {
                lines.push("gmax (search code by meaning) has not indexed this repo. Use Grep and rg here. Do not run gmax add: whether to index is the person's choice, and no person is at this session to ask.".into());
            } else {
                let hint = crate::assets::current().map(|p| p.installation().path_hint())
                    .unwrap_or("restore the gmax command to PATH");
                lines.push(format!("gmax has not indexed this repo. gmax searches code by meaning, which answers \"where is X\" or \"how does Y happen\" questions when you do not know the names to grep for. Ask the person once whether to index this repo with gmax (it runs locally; the first index of a large repo can take a while). If they say yes, run gmax add {root} (if the gmax command is missing, {hint}). If they say no, run gmax decline {root} so later sessions do not ask again. Do not index without a yes; until then use Grep and rg."));
            }
        }
        "registered" => lines.push("Registered without indexing. Do not run gmax index without explicit permission.".into()),
        "indexed" => lines.push(format!("Registry reports indexed{}. Counts are cached and do not prove the index is current.", cached(st))),
        _ => lines.push("Current-repo search readiness is unverified. Pending, error, offline and legacy/unknown metadata do not mean the repo is not set up; if a search fails, use Grep.".into()),
    }
    if st.contains_key("embeddingMigration") {
        lines.push(migration_line(st));
    }
    let daemon = daemon_state(st);
    if matches!(daemon, "offline" | "paused" | "initializing") {
        lines.push(format!("Daemon state does not establish query readiness: the gmax daemon is {daemon}, so a search may be slow or fail until it is running."));
    }
    if let Some(h) = hint(st).filter(|_| wants_hint(audience)) {
        lines.push(format!("This repo has a semantic index: for questions about where or how something happens when you do not know the exact name, search it first with the gmax semantic_search tool if it is in your tool list, otherwise run {h}. Then Read the file:line pointers it returns. Use Grep for exact names and rg for literal text/files. See the grepmax skill or gmax help-agent for result notation."));
    }
    lines.join("\n")
}

/// `runStatusCli(args)`: `gmax status --current ...` ahead of the parser.
pub fn run_status_cli(args: &[String]) -> i32 {
    let mut dir: Option<String> = None;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--current" || a == "--agent" {
        } else if a == "--json" {
            json_out = true;
        } else if a == "--cwd" && args.get(i + 1).is_some_and(|v| !v.is_empty()) {
            i += 1;
            dir = Some(args[i].clone());
        } else {
            super::out::stderr("Usage: gmax status --current [--cwd <directory>] [--json|--agent]\n");
            return 2;
        }
        i += 1;
    }
    let st = get_repo_status(dir.as_deref());
    let text = if json_out { super::out::json_stringify(&Value::Object(st)) } else { format_repo_context(&st, Audience::Full) };
    super::out::stdout(&format!("{text}\n"));
    0
}

#[cfg(test)]
mod audience_tests {
    use super::*;

    fn unindexed(declined: bool) -> Map<String, Value> {
        let v = json!({"repoRoot": "/project", "matchedRoot": null, "indexState": "not_registered", "declined": declined, "houseRules": false, "daemon": {"state": "unobserved"}, "cliHint": null});
        v.as_object().unwrap().clone()
    }

    #[test]
    fn entrypoints_with_no_person() {
        assert!(session_audience(Some("sdk-cli")) == Audience::NoPersonSession);
        for e in [None, Some(""), Some("sdk-ts"), Some("sdk-py"), Some("cli"), Some("claude-vscode"), Some("claude-desktop"), Some("local-agent"), Some("remote"), Some("mcp"), Some("SDK-CLI")] {
            assert!(session_audience(e) == Audience::Session, "{e:?}");
        }
    }

    #[test]
    fn no_person_session_is_not_asked() {
        let text = format_repo_context(&unindexed(false), Audience::NoPersonSession);
        assert!(!text.contains("Ask the person"));
        assert!(!text.contains("gmax decline"));
        assert!(text.contains("Do not run gmax add: whether to index is the person's choice, and no person is at this session to ask."));
        assert!(format_repo_context(&unindexed(false), Audience::Session).contains("Ask the person once whether to index this repo"));
    }

    #[test]
    fn no_person_session_keeps_the_declined_line() {
        let st = unindexed(true);
        assert_eq!(format_repo_context(&st, Audience::NoPersonSession), format_repo_context(&st, Audience::Session));
    }

    #[test]
    fn no_person_session_keeps_the_indexed_lines() {
        let mut st = unindexed(false);
        st.insert("indexState".into(), json!("indexed"));
        st.insert("matchedRoot".into(), json!("/project"));
        st.insert("cachedChunks".into(), json!(12));
        st.insert("cliHint".into(), json!("gmax \"<concept>\" --root '/project' --agent"));
        assert_eq!(format_repo_context(&st, Audience::NoPersonSession), format_repo_context(&st, Audience::Session));
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn windows_roots() {
        crate::paths::as_windows(|| {
            assert!(within(r"C:\w\repo", r"C:\w\repo\src"));
            assert!(!within(r"C:\w\repo\a", r"C:\w\repo\b"));
            assert!(valid_project(&json!({"root": r"C:\w\repo"})));
            assert!(!valid_project(&json!({"root": r"w\repo"})));
            assert!(primary_home().ends_with(r"\.gmax"));
        });
    }
}
