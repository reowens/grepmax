//! R6-4e, the MCP server. `run` is `gmax mcp` through the full parser (root
//! options given); `run_direct` is `bin.ts`'s fast path, `mcp` parsed alone,
//! and `mcp --existing-index-only`. Until `COMMANDS` lists `mcp`, both run
//! Node's CLI.

use super::parse::Invocation;

pub const COMMANDS: &[&str] = &[];

pub fn run(inv: &Invocation) -> i32 {
    unreachable!("{} is not ported", inv.cmd.name)
}

pub fn run_direct(argv: &[String]) -> i32 {
    unreachable!("mcp is not ported: {argv:?}")
}
