//! R6-4c, the read commands (`search`, `peek`, `trace`, `impact` and the
//! rest). A name listed in `COMMANDS` runs here; any other runs Node's CLI.

use super::parse::Invocation;

pub const COMMANDS: &[&str] = &[];

pub fn run(inv: &Invocation) -> i32 {
    unreachable!("{} is not a ported read command", inv.cmd.name)
}
