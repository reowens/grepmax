//! The first commands through the client core: `list`, `status`, `project`
//! and `help-agent`, and the printing helpers they share with Node.

mod list;
pub(crate) mod project;
pub(crate) mod status;

use super::parse::Invocation;
use serde_json::Value;

pub const COMMANDS: &[&str] = &["list", "status", "project", "help-agent"];

pub fn run(inv: &Invocation) -> i32 {
    match inv.cmd.name.as_str() {
        "list" => list::run(inv),
        "status" => status::run(inv),
        "project" => project::run(inv),
        "help-agent" => {
            super::out::stdout(&format!("{}\n", super::table::agent_cheatsheet()));
            0
        }
        other => unreachable!("{other} is not one of the first commands"),
    }
}

/// The ANSI styles `list.ts` and `status.ts` print with, on any stream.
pub mod style {
    pub fn bold(s: &str) -> String {
        format!("\x1b[1m{s}\x1b[22m")
    }
    pub fn dim(s: &str) -> String {
        format!("\x1b[2m{s}\x1b[22m")
    }
    pub fn green(s: &str) -> String {
        format!("\x1b[32m{s}\x1b[39m")
    }
    pub fn yellow(s: &str) -> String {
        format!("\x1b[33m{s}\x1b[39m")
    }
    pub fn red(s: &str) -> String {
        format!("\x1b[31m{s}\x1b[39m")
    }
    pub fn cyan(s: &str) -> String {
        format!("\x1b[36m{s}\x1b[39m")
    }
}

/// `opts.<name>` is truthy.
pub fn flag(inv: &Invocation, name: &str) -> bool {
    super::footer::truthy(inv.opts.get(name))
}

/// `opts.<name>` as a string, when it is one.
pub fn opt_str<'a>(inv: &'a Invocation, name: &str) -> Option<&'a str> {
    inv.opts.get(name).and_then(Value::as_str)
}

pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `Date.parse(iso)` for the ISO strings gmax writes; `NaN` otherwise.
pub fn date_parse(s: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(s).map_or(f64::NAN, |d| d.timestamp_millis() as f64)
}

/// `new Date(ms).toISOString()`.
pub fn iso(ms: f64) -> String {
    chrono::DateTime::from_timestamp_millis(ms.trunc() as i64)
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| "Invalid Date".into())
}

/// The "time ago" both `list.ts` (`formatDate`) and `status.ts`
/// (`formatAge`) print, from a time in ms (`NaN` prints "just now").
pub fn ago(then_ms: f64) -> String {
    let diff = now_ms() - then_ms;
    let seconds = (diff / 1000.0).floor();
    let minutes = (seconds / 60.0).floor();
    let hours = (minutes / 60.0).floor();
    let days = (hours / 24.0).floor();
    let n = super::out::js_number;
    if days > 0.0 {
        format!("{}d ago", n(days))
    } else if hours > 0.0 {
        format!("{}h ago", n(hours))
    } else if minutes > 0.0 {
        format!("{}m ago", n(minutes))
    } else {
        "just now".into()
    }
}

/// `shortenPath(p)`: the home folder as `~`, by string prefix.
pub fn shorten_path(p: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match p.strip_prefix(home.as_str()) {
        Some(rest) => format!("~{rest}"),
        None => p.to_string(),
    }
}

/// `readGlobalConfig().embedMode`, with Node's default on this platform.
pub fn embed_mode(config: &serde_json::Map<String, Value>) -> Value {
    match config.get("embedMode") {
        Some(v) if super::footer::truthy(Some(v)) => v.clone(),
        _ => Value::String(if cfg!(all(target_os = "macos", target_arch = "aarch64")) { "gpu" } else { "cpu" }.into()),
    }
}

/// `formatLegacyEmbeddingNotice(count, { agent })`.
pub fn legacy_notice(count: usize, agent: bool) -> Option<String> {
    if count == 0 {
        return None;
    }
    if agent {
        return Some(format!("legacy_embedding\tcount={count}\tstate=compatible_inferred\tfix=gmax index"));
    }
    let projects = if count == 1 { "project" } else { "projects" };
    Some(format!("INFO  Legacy embedding: {count} {projects} compatible but inferred; run 'gmax index' in each project to persist exact identity."))
}

/// The end of a command whose error Node leaves uncaught: its message on
/// stderr and exit 1 (Node also prints the stack, which differs by build).
pub fn uncaught(e: impl std::fmt::Display) -> i32 {
    super::out::error(&format!("Error: {e}"));
    1
}
