//! `src/commands/claude-code.ts`: `gmax install-claude-code`, which
//! registers the package as a Claude Code marketplace and installs or
//! updates the grepmax plugin through the `claude plugin` CLI.

use super::install_util::{exists, join, js_quote, package_root, set_exit_code, JsError};
use crate::cli::out::{error, log, stderr, stdout};
use crate::cli::store_access::js_string;
use serde_json::{Map, Value};
use std::process::{Command, Stdio};

pub fn run() -> i32 {
    install();
    super::install_util::exit_code()
}

/// `runClaudeCommand(args, { quiet, cwd })`: `execFile("claude", ["plugin",
/// ...args])`, its output passed on unless quiet.
fn claude(args: &[&str], quiet: bool, cwd: Option<&str>) -> Result<String, JsError> {
    let argv: Vec<&str> = ["plugin"].into_iter().chain(args.iter().copied()).collect();
    let cmd = format!("claude {}", argv.join(" "));
    let mut command = Command::new("claude");
    command.args(&argv).stdin(Stdio::null());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let out = run_limited(&mut command).map_err(|e| {
        let code = if e.raw_os_error() == Some(libc::ENOENT) { "ENOENT" } else { "EACCES" };
        JsError {
            name: "Error",
            message: format!("spawn claude {code}"),
            props: vec![
                format!("  errno: -{},", e.raw_os_error().unwrap_or(0)),
                format!("  code: '{code}',"),
                "  syscall: 'spawn claude',".into(),
                "  path: 'claude',".into(),
                format!("  spawnargs: [ {} ],", argv.iter().map(|a| js_quote(a)).collect::<Vec<_>>().join(", ")),
                format!("  cmd: {},", js_quote(&cmd)),
                "  stdout: '',".into(),
                "  stderr: ''".into(),
            ],
        }
    })?;
    let out_text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err_text = String::from_utf8_lossy(&out.stderr).into_owned();
    if let Some(stream) = out.overflow {
        return Err(JsError {
            name: "RangeError",
            message: format!("{stream} maxBuffer length exceeded"),
            props: vec![
                "  code: 'ERR_CHILD_PROCESS_STDIO_MAXBUFFER',".into(),
                format!("  cmd: {},", js_quote(&cmd)),
                format!("  stdout: {},", js_quote(&out_text)),
                format!("  stderr: {}", js_quote(&err_text)),
            ],
        });
    }
    if !out.status.success() {
        let (code, signal) = match (out.status.code(), crate::sys::process::exit_signal(&out.status)) {
            (Some(c), _) => (c.to_string(), "null".to_string()),
            (None, s) => ("null".to_string(), format!("'{}'", signal_name(s.unwrap_or(0)))),
        };
        return Err(JsError {
            name: "Error",
            message: format!("Command failed: {cmd}\n{err_text}"),
            props: vec![format!("  code: {code},"), format!("  killed: {},", out.killed), format!("  signal: {signal},"), format!("  cmd: {},", js_quote(&cmd)),
                format!("  stdout: {},", js_quote(&out_text)),
                format!("  stderr: {}", js_quote(&err_text)),
            ],
        });
    }
    if !quiet {
        stdout(&out_text);
        stderr(&err_text);
    }
    Ok(out_text)
}

const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
const MAX_BUFFER: usize = 2 * 1024 * 1024;

struct Limited {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    killed: bool,
    overflow: Option<&'static str>,
}

/// `execFile`'s `timeout: 60_000` and `maxBuffer: 2 MiB`: past either the
/// child gets SIGTERM, as Node's default `killSignal`.
fn run_limited(command: &mut Command) -> std::io::Result<Limited> {
    use std::io::Read;
    use std::sync::{Arc, Mutex};
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let overflow: Arc<Mutex<Option<&'static str>>> = Arc::new(Mutex::new(None));
    let reader = |mut pipe: Box<dyn Read + Send>, name: &'static str| {
        let overflow = overflow.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_BUFFER {
                    buf.truncate(MAX_BUFFER);
                    overflow.lock().unwrap().get_or_insert(name);
                    break;
                }
            }
            buf
        })
    };
    let out = reader(Box::new(child.stdout.take().expect("piped stdout")), "stdout");
    let err = reader(Box::new(child.stderr.take().expect("piped stderr")), "stderr");
    let deadline = std::time::Instant::now() + TIMEOUT;
    let mut killed = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if !killed && (std::time::Instant::now() >= deadline || overflow.lock().unwrap().is_some()) {
            let _ = crate::sys::process::kill(child.id() as i32, crate::sys::process::SIGTERM);
            killed = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    let overflow = *overflow.lock().unwrap();
    Ok(Limited { status, stdout, stderr, killed: killed && overflow.is_none(), overflow })
}

fn signal_name(sig: i32) -> &'static str {
    match sig {
        crate::sys::process::SIGTERM => "SIGTERM",
        crate::sys::process::SIGKILL => "SIGKILL",
        crate::sys::process::SIGINT => "SIGINT",
        crate::sys::process::SIGSEGV => "SIGSEGV",
        crate::sys::process::SIGABRT => "SIGABRT",
        _ => "SIGHUP",
    }
}

/// `parseList(raw, label)`: an array of objects, each with a non-empty
/// string `name` (marketplaces) or `id` (plugins).
fn parse_list(raw: &str, label: &str) -> Result<Vec<Map<String, Value>>, JsError> {
    let parsed = super::install_util::parse_json(raw)?;
    let key = if label == "marketplace list" { "name" } else { "id" };
    let bad = || JsError::error(format!("Unexpected Claude {label} response; configuration preserved"));
    let Value::Array(entries) = parsed else { return Err(bad()) };
    entries
        .into_iter()
        .map(|entry| match entry {
            Value::Object(m) if m.get(key).and_then(Value::as_str).is_some_and(|s| !s.is_empty()) => Ok(m),
            _ => Err(bad()),
        })
        .collect()
}

/// `String(entry[key])`.
fn field(entry: &Map<String, Value>, key: &str) -> String {
    entry.get(key).map(js_string).unwrap_or_else(|| "undefined".into())
}

/// Claude Code stops updating a GitHub marketplace once the commit a plugin was
/// installed from leaves the repository, which rewriting gmax's history did.
/// The installed package carries the same plugin, so it can be registered from
/// there. Only the official source with user installs qualifies: project and
/// administrator settings stay as they are. Node's CLI has no such repair.
fn repairable(error: &JsError, registered: &Map<String, Value>, installed: &[Map<String, Value>]) -> bool {
    error.message.contains("GitHub address may belong to somebody else now")
        && registered.get("source").and_then(Value::as_str) == Some("github")
        && registered.get("repo").and_then(Value::as_str) == Some("reowens/grepmax")
        && installed.iter().all(|entry| entry.get("scope").and_then(Value::as_str) == Some("user"))
}

/// `installPlugin()`.
pub fn install() {
    if let Err(e) = try_install() {
        error("❌ Error installing plugin:");
        error(&e.inspect());
        error("\nTroubleshooting:");
        error("- Ensure you have Claude Code version 2.0.36 or higher installed");
        error("- Try running: claude plugin marketplace list");
        set_exit_code(1);
    }
}

fn try_install() -> Result<(), JsError> {
    if let Some(payload) = crate::assets::current() {
        payload.plugins().map_err(|e| JsError::error(format!("{e:#}")))?;
    }
    let marketplace_path = package_root();
    let marketplace_json = join(&[&marketplace_path, ".claude-plugin", "marketplace.json"]);
    if !exists(&marketplace_json) {
        error(&format!("❌ Could not find marketplace.json at {marketplace_json}"));
        error("   Is gmax installed correctly?");
        set_exit_code(1);
        return Ok(());
    }
    log(&format!("Installing plugin from {marketplace_path}"));

    let marketplaces = parse_list(&claude(&["marketplace", "list", "--json"], true, None)?, "marketplace list")?;
    let installed: Vec<_> = parse_list(&claude(&["list", "--json"], true, None)?, "plugin list")?
        .into_iter()
        .filter(|entry| entry.get("id").and_then(Value::as_str) == Some("grepmax@grepmax"))
        .collect();
    let updates: Vec<_> = installed.iter().filter(|entry| entry.get("scope").and_then(Value::as_str) != Some("managed")).collect();
    for entry in &updates {
        let scope = field(entry, "scope");
        if !["user", "project", "local"].contains(&scope.as_str()) {
            return Err(JsError::error("Unknown gmax installation scope; configuration preserved"));
        }
        let project = entry.get("projectPath").and_then(Value::as_str);
        if scope != "user" && !project.is_some_and(exists) {
            return Err(JsError::error("Missing gmax installation project; configuration preserved"));
        }
    }
    if !installed.is_empty() && updates.is_empty() {
        log("gmax is managed by your administrator; installation preserved.");
        return Ok(());
    }
    let mut reinstall = false;
    if let Some(registered) = marketplaces.iter().find(|entry| entry.get("name").and_then(Value::as_str) == Some("grepmax")) {
        match claude(&["marketplace", "update", "grepmax"], false, None) {
            Ok(_) => log("✔ Marketplace refreshed (existing source preserved)"),
            Err(e) if repairable(&e, registered, &installed) => {
                // Removing the marketplace uninstalls its plugin. A failure
                // past this point is repaired by running the command again.
                claude(&["marketplace", "remove", "grepmax", "--scope", "user"], true, None)?;
                claude(&["marketplace", "add", &marketplace_path], true, None)?;
                reinstall = true;
            }
            Err(e) => return Err(e),
        }
    } else {
        claude(&["marketplace", "add", &marketplace_path], false, None)?;
        log("✔ Marketplace registered (local)");
    }
    if reinstall {
        claude(&["install", "grepmax@grepmax", "--scope", "user"], true, None)?;
        if updates.iter().any(|entry| entry.get("enabled") == Some(&Value::Bool(false))) {
            claude(&["disable", "grepmax@grepmax", "--scope", "user"], true, None)?;
        }
        log("✔ Plugin refreshed from your installed gmax");
    } else if updates.is_empty() {
        claude(&["install", "grepmax@grepmax", "--scope", "user"], false, None)?;
    } else {
        for entry in &updates {
            let scope = field(entry, "scope");
            let cwd = (scope != "user").then(|| field(entry, "projectPath"));
            claude(&["update", "grepmax@grepmax", "--scope", &scope], false, cwd.as_deref())?;
        }
    }
    log("✅ Successfully refreshed the gmax plugin for Claude Code");
    log("\nNext steps:");
    log("1. Restart Claude Code if it's running");
    log("2. In a repo gmax has not indexed, your agent asks once whether to index it (`gmax add`); a no is remembered (`gmax decline`)");
    log("3. The plugin starts the gmax MCP server (core tools, semantic_search first) and its hooks point the agent at it");
    log("\nTo update the plugin after upgrading gmax:");
    log("  gmax install-claude-code");
    Ok(())
}
