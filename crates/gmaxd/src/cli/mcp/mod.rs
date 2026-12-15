//! R6-4e, the MCP server (`src/commands/mcp.ts`) over stdio JSON-RPC, as
//! `@modelcontextprotocol/server` 2.4.0's `serveStdio` frames it. `run` is
//! `gmax mcp` through the full parser (root options given); `run_direct` is
//! `bin.ts`'s fast path, `mcp` parsed alone, and `mcp --existing-index-only`.
//!
//! Both protocol eras (2025 and 2026-07-28, `rpc.rs`), `tools/list` for
//! both profiles, tool input validation, cancellation, every tool in the
//! catalog (`tools::PORTED`; the model tools call the local LLM server from
//! this process as Node's do) and the document-search bridge
//! (`documents.rs`) run here. A path not ported (another embedding tier
//! with no daemon) answers a tool error naming it. `GMAX_RUST_MCP=0`
//! selects Node's server instead.

mod audit;
mod context;
mod documents;
mod era;
mod exec;
mod files;
mod history;
mod status;
mod graph;
mod impact;
pub(crate) mod investigate;
mod message;
mod peek;
mod reads;
pub(crate) mod review;
mod rpc;
mod schema;
mod semantic;
mod summary;
mod symbols;
mod tools;
mod trace;

use super::parse::Invocation;
use super::{help, out, parse, table};

/// `mcp::COMMANDS.contains(&name)` in `cli/mod.rs`: true for `mcp` unless
/// `GMAX_RUST_MCP=0`, which hands the server to Node.
pub struct RustMcpGate;
pub const COMMANDS: RustMcpGate = RustMcpGate;

impl RustMcpGate {
    pub fn contains(&self, name: &&str) -> bool {
        *name == "mcp" && std::env::var("GMAX_RUST_MCP").as_deref() != Ok("0")
    }
}

pub fn run(_inv: &Invocation) -> i32 {
    action()
}

pub fn run_direct(argv: &[String]) -> i32 {
    if argv.join(" ") == "mcp --existing-index-only" {
        return documents::serve();
    }
    match parse_alone(&argv[1..]) {
        Ok(()) => action(),
        Err(code) => code,
    }
}

/// `mcp.parseAsync(argv.slice(1), {from: "user"})`: commander on the `mcp`
/// command alone, which has no options or arguments.
fn parse_alone(args: &[String]) -> Result<(), i32> {
    let cmd = table::root().find("mcp").expect("mcp in the command table");
    let (mut operands, mut unknown) = (vec![], vec![]);
    for (i, a) in args.iter().enumerate() {
        if a == "--" && unknown.is_empty() {
            operands.extend(args[i + 1..].iter().cloned());
            break;
        }
        if !unknown.is_empty() || (a.len() > 1 && a.starts_with('-')) {
            unknown.push(a.clone());
        } else {
            operands.push(a.clone());
        }
    }
    if unknown.iter().any(|a| a == "-h" || a == "--help") {
        out::stdout(&help::format(&[cmd], out::help_width(false)));
        return Err(0);
    }
    if let Some(flag) = unknown.first() {
        let longs: Vec<String> = help::visible_options(cmd).iter().filter_map(|o| o.long.clone()).collect();
        let hint = if flag.starts_with("--") { parse::suggest_similar(flag, &longs) } else { String::new() };
        out::stderr(&format!("error: unknown option '{flag}'{hint}\n"));
        return Err(1);
    }
    if !operands.is_empty() {
        let n = operands.len();
        out::stderr(&format!("error: too many arguments. Expected 0 arguments but got {n}: {}.\n", operands.join(", ")));
        return Err(1);
    }
    Ok(())
}

/// `parseMcpToolProfile(process.env.GMAX_MCP_TOOL_PROFILE)`.
fn profile() -> Result<bool, ()> {
    match std::env::var("GMAX_MCP_TOOL_PROFILE") {
        Err(_) => Ok(false),
        Ok(v) if v == "full" => Ok(false),
        Ok(v) if v == "core" => Ok(true),
        Ok(_) => Err(()),
    }
}

/// The `mcp` command's action.
fn action() -> i32 {
    let Ok(core) = profile() else {
        out::stderr("gmax: GMAX_MCP_TOOL_PROFILE must be exactly core or full (or unset)\n");
        return 2;
    };
    crate::sys::title::set("gmax-mcp");
    // `resourceBudget.registerClient()`, released at exit; a refusal leaves
    // the server running and heavy work paused.
    use crate::cli::admin::budget::{Budget, Reservation};
    let registered = if cfg!(target_os = "macos") && !cfg!(test) { Budget::daemon().register_client() } else { Ok(Reservation::none()) };
    let mut client = registered.unwrap_or_else(|e| {
        out::stderr(&format!("gmax: resource coordination unavailable; heavy work paused ({})\n", e.message));
        Reservation::none()
    });
    let code = rpc::serve(core);
    let _ = client.release();
    code
}
