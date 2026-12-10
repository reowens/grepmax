//! R6-4d, the project and admin commands (`add`, `index`, `watch`,
//! `doctor`, the installers and the rest). A name listed in `COMMANDS` runs
//! here; any other runs Node's CLI.

mod config;
mod decline;
mod globalcfg;
mod jsobj;
// Shared by the admin commands; add, index and watch use what remove does not.
#[allow(dead_code)]
mod procs;
mod remove;

use super::parse::Invocation;
use crate::cli::store_access::js_string;
use serde_json::Value;

pub const COMMANDS: &[&str] = &["config", "decline", "remove"];

pub fn run(inv: &Invocation) -> i32 {
    match inv.cmd.name.as_str() {
        "config" => config::run(inv),
        "decline" => decline::run(inv),
        "remove" => remove::run(inv),
        other => unreachable!("{other} is not a ported admin command"),
    }
}

/// `opts.<name>` when it is a string (commander leaves an unset option
/// undefined).
pub fn opt<'a>(inv: &'a Invocation, name: &str) -> Option<&'a str> {
    inv.opts.get(name).and_then(Value::as_str)
}

/// The command's `index`th declared argument, when given.
pub fn opt_arg(inv: &Invocation, index: usize) -> Option<&str> {
    inv.args.get(index).and_then(Value::as_str)
}

/// `` `${v}` `` for a value that may be undefined.
pub fn js_str(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

pub use super::out::node_fs_error;

/// `path.basename(p)`.
pub fn basename(p: &str) -> String {
    crate::walk::node_path::basename(p).to_string()
}

/// `` ` (${chunkCount.toLocaleString()} chunks)` `` when the count is truthy.
pub fn chunk_suffix(count: Option<&Value>) -> String {
    match count.and_then(Value::as_f64) {
        Some(n) if n != 0.0 && !n.is_nan() => {
            let text = if n.fract() == 0.0 && n.abs() < 9e15 { crate::cli::out::locale_int(n as i64) } else { crate::cli::out::js_number(n) };
            format!(" ({text} chunks)")
        }
        _ => String::new(),
    }
}

/// `assertStoreMutationAllowed()`: its throw's message.
pub fn store_mutation_check() -> Result<(), String> {
    match crate::meta::store_mutation_denied_reason() {
        Some(reason) => Err(format!("gmax store mutation blocked: {reason}")),
        None => Ok(()),
    }
}

/// A write through `new VectorDB(lancedbDir)`: the store under a shared
/// lease, opened in-process for `f`.
pub fn local_store_write<T>(
    lancedb_dir: &str,
    f: impl AsyncFnOnce(&crate::write::table::WriteTable) -> anyhow::Result<T>,
) -> Result<T, String> {
    use crate::lease::{Options, StoreLease};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax")).map_err(|e| e.to_string())?;
    let result = rt.block_on(async {
        let table = crate::write::table::WriteTable::connect(lancedb_dir).await?;
        f(&table).await
    });
    let _ = lease.release();
    result.map_err(|e| e.to_string())
}
