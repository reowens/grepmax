//! The `gmax` command in Rust: the same binary as `gmaxd`, run as `gmax` (or
//! `gmaxd gmax ...`). It follows `bin.ts` and `index.ts`: store selection,
//! the legacy-index warning, commander's parse, help and errors from Node's
//! command table, then the command. A command not yet ported runs Node's CLI
//! with the same arguments, so the binary can stand in for `gmax` while the
//! port is partial.

// The shared client API: R6-4b to R6-4e use what the first commands do not.
#[allow(dead_code)]
pub mod footer;
pub mod help;
pub(crate) mod embed_local;
#[allow(dead_code)]
pub mod home;
#[allow(dead_code)]
pub mod ipc;
pub(crate) mod js_json;
pub(crate) mod js_regex;
#[allow(dead_code)]
pub mod out;
pub mod parse;
#[allow(dead_code)]
pub mod project;
#[allow(dead_code)]
pub mod repo_status;
#[allow(dead_code)]
pub mod store_access;
pub mod table;

mod commands;

pub mod admin;
pub mod hooks;
pub mod mcp;
pub mod read;

use serde_json::Value;

/// `explicitCommand(argv)` of `cli-command.ts`.
pub fn explicit_command(argv: &[String]) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--store" {
            argv.get(i + 1)?;
            i += 1;
        } else if arg.starts_with("--store=") {
        } else if arg == "--" {
            return argv.get(i + 1).cloned();
        } else {
            return (!arg.starts_with('-')).then(|| arg.clone());
        }
        i += 1;
    }
    None
}

/// `JSON.stringify(v, null, 2)`.
#[allow(dead_code)]
pub fn json_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// Whether the top-level command `name` runs in Rust.
fn ported(name: &str) -> bool {
    commands::COMMANDS.contains(&name)
        || read::COMMANDS.contains(&name)
        || admin::COMMANDS.contains(&name)
        || mcp::COMMANDS.contains(&name)
}

/// Whether Rust answers this command line, or Node's CLI should.
fn rust_answers(argv: &[String]) -> bool {
    match explicit_command(argv) {
        Some(name) if name == "help" => true,
        Some(name) => match table::root().find(&name) {
            Some(c) => ported(&c.name),
            None => ported("search"),
        },
        // Only root options, or an operand that is not a command: the
        // default command, `search`, unless it is the root's help or version.
        None => ported("search") || argv.iter().take_while(|a| *a != "--").any(|a| matches!(a.as_str(), "-h" | "--help" | "-V" | "--version")),
    }
}

/// Node's CLI with the same arguments: `GMAX_NODE` (default `node`) running
/// `GMAX_NODE_ENTRY` (default the installed package's `dist/bin.js`).
/// The command line after `gmax`, as typed: `gmax ...` is args[1..],
/// `gmaxd gmax ...` args[2..].
pub(crate) fn original_argv() -> Vec<String> {
    let args: Vec<String> = std::env::args().collect();
    let argv0 = args.first().map(|a| crate::walk::node_path::basename(a).to_string()).unwrap_or_default();
    let skip = if argv0 != "gmax" && args.get(1).map(String::as_str) == Some("gmax") { 2 } else { 1 };
    args.into_iter().skip(skip).collect()
}

/// Node's CLI with the command line as typed, for a path not yet ported.
pub(crate) fn hand_off() -> i32 {
    node_fallback(&original_argv())
}

pub(crate) fn node_fallback(argv: &[String]) -> i32 {
    let node = std::env::var("GMAX_NODE").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "node".into());
    let entry = node_entry();
    let err = crate::sys::process::exec(std::process::Command::new(&node).arg(&entry).args(argv));
    out::error(&format!("gmax: could not run Node's CLI ({node} {entry}): {err}"));
    127
}

/// Node's CLI entry: `GMAX_NODE_ENTRY`, which the npm launcher sets for
/// every run it starts and their children, else the installed package's
/// `dist/bin.js` in npm's global folder for a binary run directly.
pub(crate) fn node_entry() -> String {
    node_entry_from(std::env::var("GMAX_NODE_ENTRY").ok(), std::env::var("APPDATA").ok(), &crate::sys::host::home_dir(), cfg!(windows))
}

/// npm's global folder is `{prefix}/lib/node_modules` on Unix, here with
/// the prefix `~/.local`, and `{prefix}\node_modules` on Windows, with no
/// `lib`, where the prefix is `%APPDATA%\npm`.
fn node_entry_from(entry: Option<String>, appdata: Option<String>, home: &str, windows: bool) -> String {
    if let Some(entry) = entry.filter(|v| !v.is_empty()) {
        return entry;
    }
    if windows {
        let appdata = appdata.filter(|v| !v.is_empty()).unwrap_or_else(|| format!(r"{home}\AppData\Roaming"));
        return format!(r"{appdata}\npm\node_modules\grepmax\dist\bin.js");
    }
    format!("{home}/.local/lib/node_modules/grepmax/dist/bin.js")
}

/// `gmax <argv>`; the process exit code.
pub fn main(argv: Vec<String>) -> i32 {
    if argv.first().map(String::as_str) == Some("status") && argv.iter().any(|a| a == "--current") {
        return repo_status::run_status_cli(&argv[1..]);
    }
    if argv.join(" ") == "mcp --existing-index-only" {
        return if ported("mcp") { mcp::run_direct(&argv) } else { node_fallback(&argv) };
    }
    if argv.iter().any(|a| a == "--existing-index-only") {
        out::stderr("gmax: use exactly mcp --existing-index-only\n");
        return 2;
    }
    let root_option = |a: &String| ["--store", "--version", "-V"].contains(&a.as_str()) || a.starts_with("--store=");
    if argv.first().map(String::as_str) == Some("mcp") && !argv.iter().any(root_option) {
        if !ported("mcp") {
            return node_fallback(&argv);
        }
        if let Err(code) = home::select(&argv) {
            return code;
        }
        return mcp::run_direct(&argv);
    }
    if !rust_answers(&argv) {
        return node_fallback(&argv);
    }
    // `src/index.ts`'s `process.title = "gmax"`.
    crate::sys::title::set("gmax");
    if let Err(code) = home::select(&argv) {
        return code;
    }
    if let Some(dir) = home::legacy_project_index() {
        out::log(&format!("⚠️  Legacy per-project index detected at {dir}"));
        out::log("   gmax now uses a centralized index at ~/.gmax/lancedb/.");
        out::log("   Run 'gmax index' to re-index into the centralized store.");
    }
    let positional = explicit_command(&argv).as_deref() == Some("recover");
    let inv = match parse::parse(&argv, positional) {
        Ok(inv) => inv,
        Err(code) => return code,
    };
    let name = inv.path.first().copied().unwrap_or("search");
    if commands::COMMANDS.contains(&name) {
        commands::run(&inv)
    } else if read::COMMANDS.contains(&name) {
        read::run(&inv)
    } else if admin::COMMANDS.contains(&name) {
        admin::run(&inv)
    } else if mcp::COMMANDS.contains(&name) {
        mcp::run(&inv)
    } else {
        node_fallback(&argv)
    }
}

#[cfg(test)]
mod tests {
    use super::node_entry_from;

    #[test]
    fn node_entry_is_the_launchers_else_npms_global_folder() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(node_entry_from(some("/opt/g/dist/bin.js"), None, "/home/ana", false), "/opt/g/dist/bin.js");
        assert_eq!(node_entry_from(some(""), None, "/home/ana", false), "/home/ana/.local/lib/node_modules/grepmax/dist/bin.js");
        assert_eq!(
            node_entry_from(None, some(r"C:\Users\ana\AppData\Roaming"), r"C:\Users\ana", true),
            r"C:\Users\ana\AppData\Roaming\npm\node_modules\grepmax\dist\bin.js"
        );
        assert_eq!(node_entry_from(None, None, r"C:\Users\ana", true), r"C:\Users\ana\AppData\Roaming\npm\node_modules\grepmax\dist\bin.js");
        assert_eq!(node_entry_from(some(r"D:\g\dist\bin.js"), some(r"C:\x"), r"C:\Users\ana", true), r"D:\g\dist\bin.js");
    }
}
