//! R6-4c, the read commands (`search`, `peek`, `trace`, `impact` and the
//! rest). A name listed in `COMMANDS` runs here; any other runs Node's CLI.

// Shared by the read commands; trace, impact and search use what peek does not.
#[allow(dead_code)]
mod callsites;
#[allow(dead_code)]
pub(crate) mod common;
pub(crate) mod audit;
mod dead;
mod similar;
pub(crate) mod surprises;
mod extract;
mod skeleton;
mod symbols;
pub(crate) mod peek;
pub(crate) mod search;
pub(crate) mod search_format;
pub(crate) mod search_libs;
mod search_render;
mod search_server;
pub(crate) mod impact;
mod trace;
mod trace_evidence;
pub(crate) mod log;
mod test_find;
mod related;
pub(crate) mod context;

use super::parse::Invocation;

pub const COMMANDS: &[&str] = &["peek", "dead", "audit", "similar", "surprises", "search", "trace", "impact", "extract", "skeleton", "symbols", "diff", "recent", "related", "context", "log", "test"];

pub fn run(inv: &Invocation) -> i32 {
    match inv.cmd.name.as_str() {
        "peek" => peek::run(inv),
        "search" => search::run(piped_agent(inv).as_ref().unwrap_or(inv)),
        "trace" => trace::run(inv),
        "impact" => impact::run(inv),
        "dead" => dead::run(inv),
        "audit" => audit::run(inv),
        "similar" => similar::run(inv),
        "surprises" => surprises::run(inv),
        "extract" => extract::run(inv),
        "skeleton" => skeleton::run(inv),
        "symbols" => symbols::run(inv),
        "log" => log::run(inv),
        "test" => test_find::run(inv),
        "related" => related::run(inv),
        "context" => context::run(inv),
        "diff" | "recent" => deprecated(&inv.cmd.name),
        other => unreachable!("{other} is not a ported read command"),
    }
}

/// `SEARCH_VIEW_FLAGS` in `search.ts`: piped output with none of the options
/// that choose a view gets `--agent`'s view, since the reader is most likely
/// an agent. `None` keeps the invocation as given.
fn piped_agent(inv: &Invocation) -> Option<Invocation> {
    use std::io::IsTerminal;
    const VIEW_FLAGS: [&str; 7] = ["agent", "compact", "plain", "content", "scores", "contextForLlm", "skeleton"];
    if std::io::stdout().is_terminal() || VIEW_FLAGS.iter().any(|f| common::flag(inv, f)) {
        return None;
    }
    let mut opts = inv.opts.clone();
    opts.insert("agent".into(), serde_json::Value::Bool(true));
    Some(Invocation { path: inv.path.clone(), cmd: inv.cmd, opts, globals: inv.globals.clone(), args: inv.args.clone(), raw: inv.raw.clone() })
}

/// `diff.ts` and `recent.ts`: retired, each says so and exits 1.
fn deprecated(name: &str) -> i32 {
    super::out::error(&format!("gmax {name} is deprecated; use 'gmax log <path-or-symbol>' instead"));
    1
}
