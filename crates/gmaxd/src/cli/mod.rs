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

/// The command line after `gmax`, as typed: `gmax ...` is args[1..],
/// `gmaxd gmax ...` args[2..].
pub(crate) fn original_argv() -> Vec<String> {
    let args: Vec<String> = std::env::args().collect();
    let argv0 = args.first().map(|a| crate::walk::node_path::basename(a).to_string()).unwrap_or_default();
    let skip = if argv0 != "gmax" && args.get(1).map(String::as_str) == Some("gmax") { 2 } else { 1 };
    args.into_iter().skip(skip).collect()
}

/// A case gmax does not support: `gmax: <what>` on stderr, exit 2.
pub(crate) fn refuse(what: &str) -> i32 {
    out::stderr(&format!("gmax: {what}\n"));
    2
}

/// The grepmax package's folder, where ONNX Runtime (`node_modules/onnxruntime-node`),
/// the grammars, the plugin and `mlx-embed-server` are: `GMAX_PACKAGE_ROOT`
/// (the launcher sets it), else found from this binary (a postinstall link
/// inside the package, or the platform package beside or below it), else
/// npm's global folder.
pub(crate) fn package_root() -> String {
    if let Some(root) = std::env::var("GMAX_PACKAGE_ROOT").ok().filter(|v| !v.is_empty()) {
        return root;
    }
    if let Some(root) = std::env::current_exe().ok().and_then(|e| std::fs::canonicalize(e).ok()).and_then(|e| package_root_above(&e)) {
        return root.display().to_string();
    }
    global_package_root(std::env::var("APPDATA").ok(), &crate::sys::host::home_dir(), cfg!(windows))
}

/// The first folder above `exe` that is the grepmax package, or a
/// `node_modules` holding it: `<grepmax>/dist/launcher.js` (the postinstall
/// link), `<grepmax>/node_modules/grepmax-<platform>/gmaxd` and
/// `<node_modules>/grepmax-<platform>/gmaxd`.
fn package_root_above(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let is_grepmax = |dir: &std::path::Path| {
        std::fs::read_to_string(dir.join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .is_some_and(|v| v.get("name").and_then(Value::as_str) == Some("grepmax"))
    };
    exe.ancestors().skip(1).find_map(|dir| {
        if is_grepmax(dir) {
            return Some(dir.to_path_buf());
        }
        let sibling = dir.join("grepmax");
        (dir.file_name().is_some_and(|n| n == "node_modules") && is_grepmax(&sibling)).then_some(sibling)
    })
}

/// npm's global folder is `{prefix}/lib/node_modules` on Unix, here with
/// the prefix `~/.local`, and `{prefix}\node_modules` on Windows, with no
/// `lib`, where the prefix is `%APPDATA%\npm`.
fn global_package_root(appdata: Option<String>, home: &str, windows: bool) -> String {
    if windows {
        let appdata = appdata.filter(|v| !v.is_empty()).unwrap_or_else(|| format!(r"{home}\AppData\Roaming"));
        return format!(r"{appdata}\npm\node_modules\grepmax");
    }
    format!("{home}/.local/lib/node_modules/grepmax")
}

/// The hook names `gmax hook <name>` runs (`plugins/grepmax/hooks.json`).
const HOOKS: &[&str] = &["start", "stop", "cwd-changed", "subagent-start", "pre-grep", "activity", "repo-status", "watch-lease"];

/// `gmax <argv>`; the process exit code.
pub fn main(argv: Vec<String>) -> i32 {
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

#[cfg(test)]
mod tests {
    use super::{global_package_root, package_root_above};

    #[test]
    fn the_global_package_root_is_npms_global_folder() {
        assert_eq!(global_package_root(None, "/home/ana", false), "/home/ana/.local/lib/node_modules/grepmax");
        assert_eq!(
            global_package_root(Some(r"C:\Users\ana\AppData\Roaming".into()), r"C:\Users\ana", true),
            r"C:\Users\ana\AppData\Roaming\npm\node_modules\grepmax"
        );
        assert_eq!(global_package_root(None, r"C:\Users\ana", true), r"C:\Users\ana\AppData\Roaming\npm\node_modules\grepmax");
    }

    #[test]
    fn the_package_root_is_found_above_the_binary() {
        let dir = std::env::temp_dir().join(format!("gmax-package-root-{}", std::process::id()));
        let modules = dir.join("lib").join("node_modules");
        let grepmax = modules.join("grepmax");
        let nested = grepmax.join("node_modules").join("grepmax-linux-x64-gnu");
        let hoisted = modules.join("grepmax-linux-x64-gnu");
        for d in [&grepmax.join("dist"), &nested, &hoisted] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(grepmax.join("package.json"), r#"{"name":"grepmax"}"#).unwrap();
        std::fs::write(nested.join("package.json"), r#"{"name":"grepmax-linux-x64-gnu"}"#).unwrap();
        assert_eq!(package_root_above(&grepmax.join("dist").join("launcher.js")), Some(grepmax.clone()));
        assert_eq!(package_root_above(&nested.join("gmaxd")), Some(grepmax.clone()));
        assert_eq!(package_root_above(&hoisted.join("gmaxd")), Some(grepmax.clone()));
        assert_eq!(package_root_above(&dir.join("gmaxd")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
