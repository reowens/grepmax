//! R6-4c, the read commands (`search`, `peek`, `trace`, `impact` and the
//! rest). A name listed in `COMMANDS` runs here; any other runs Node's CLI.

// Shared by the read commands; trace, impact and search use what peek does not.
#[allow(dead_code)]
mod callsites;
#[allow(dead_code)]
mod common;
mod peek;

use super::parse::Invocation;

pub const COMMANDS: &[&str] = &["peek"];

pub fn run(inv: &Invocation) -> i32 {
    match inv.cmd.name.as_str() {
        "peek" => peek::run(inv),
        other => unreachable!("{other} is not a ported read command"),
    }
}
