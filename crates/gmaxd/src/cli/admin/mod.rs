//! R6-4d, the project and admin commands (`add`, `index`, `watch`,
//! `doctor`, the installers and the rest). A name listed in `COMMANDS` runs
//! here; any other runs Node's CLI.

use super::parse::Invocation;

pub const COMMANDS: &[&str] = &[];

pub fn run(inv: &Invocation) -> i32 {
    unreachable!("{} is not a ported admin command", inv.cmd.name)
}
