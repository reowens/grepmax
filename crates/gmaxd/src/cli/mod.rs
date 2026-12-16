//! The `gmax` command in Rust: the same binary as `gmaxd`, run as `gmax` (or
//! `gmaxd gmax ...`). It follows `bin.ts` and `index.ts`: store selection,
//! the legacy-index warning, commander's parse, help and errors from Node's
//! command table, then the command. Node's CLI never runs: a case gmax does
//! not support is refused on stderr with exit 2 ([`refuse`]). `gmax hook
//! <name>` runs the plugin hooks, as `gmaxd hook <name>` does.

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

/// Strip the extra CLI selector only for `gmaxd gmax ...`. The first
/// argument of `grepmax gmax` is a literal search query.
pub(crate) fn original_argv() -> Vec<String> {
    let args: Vec<String> = std::env::args().collect();
    let direct = args.first().is_some_and(crate::sys::process::named_gmax);
    let skip = if !direct && args.get(1).map(String::as_str) == Some("gmax") { 2 } else { 1 };
    args.into_iter().skip(skip).collect()
}

/// A case gmax does not support: `gmax: <what>` on stderr, exit 2.
pub(crate) fn refuse(what: &str) -> i32 {
    out::stderr(&format!("gmax: {what}\n"));
    2
}

/// Installed binaries use only the validated platform payload. Raw developer
/// builds can still use their own checkout or the differential harness root.
pub(crate) fn package_root() -> String {
    crate::assets::root().display().to_string()
}

/// The hook names `gmax hook <name>` runs (`plugins/grepmax/hooks.json`).
const HOOKS: &[&str] = &["start", "stop", "droid-start", "droid-stop", "opencode-start", "opencode-stop", "opencode-skill", "cwd-changed", "subagent-start", "pre-grep", "activity", "repo-status", "watch-lease"];

/// `gmax <argv>`; the process exit code.
pub fn main(argv: Vec<String>) -> i32 {
    // Internal npm handover probes. Never select a project, open a store
    // or autostart a service while deciding whether a restart is allowed.
    if argv.as_slice() == ["--service-start-allowed"] {
        if ipc::daemon_start_denied_reason().is_some()
            || std::env::var("GMAX_NO_DAEMON").as_deref() == Ok("1")
            || std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1")
        {
            return 1;
        }
        println!("allowed");
        return 0;
    }
    if argv.as_slice() == ["--service-version"] {
        let pong = ipc::send(&serde_json::json!({"cmd": "ping"}), Some(3000));
        if pong["ok"] != true { return 1; }
        let Some(version) = pong["version"].as_str() else { return 1 };
        println!("{version}");
        return 0;
    }
    if argv.first().is_some_and(|s| s == "pdf") {
        return crate::pdf::run(&argv[1..]);
    }
    // Storage management must work even when the current store cannot open.
    if argv.first().is_some_and(|s| s == "storage") {
        return crate::storage::run(&argv[1..]);
    }
    if argv.first().map(String::as_str) == Some("hook") && argv.get(1).is_some_and(|h| HOOKS.contains(&h.as_str())) {
        return hooks::run(&argv[1..]);
    }
    if argv.first().map(String::as_str) == Some("status") && argv.iter().any(|a| a == "--current") {
        return repo_status::run_status_cli(&argv[1..]);
    }
    if argv.join(" ") == "mcp --existing-index-only" {
        return mcp::run_direct(&argv);
    }
    if argv.iter().any(|a| a == "--existing-index-only") {
        out::stderr("gmax: use exactly mcp --existing-index-only\n");
        return 2;
    }
    let root_option = |a: &String| ["--store", "--version", "-V"].contains(&a.as_str()) || a.starts_with("--store=");
    if argv.first().map(String::as_str) == Some("mcp") && !argv.iter().any(root_option) {
        if let Err(code) = home::select(&argv) {
            return code;
        }
        return mcp::run_direct(&argv);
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
        refuse(&format!("{name} is not a gmax command; run gmax --help for the list"))
    }
}
