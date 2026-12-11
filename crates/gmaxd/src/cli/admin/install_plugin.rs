//! `src/commands/plugin.ts`: `gmax plugin` shows each client's status, and
//! `plugin add|update|remove [client]` runs the installers for Claude Code,
//! OpenCode, Codex and Factory Droid.

use super::install_util::{command_exists, exists, exit_code, home, join, read, resolve, rm_rf, JsError, Stop};
use super::{install_claude, install_codex, install_droid, install_opencode, opt_arg};
use crate::cli::out::{error, log};
use crate::cli::parse::Invocation;
use std::process::{Command, Stdio};

struct Client {
    name: &'static str,
    id: &'static str,
}

const CLIENTS: [Client; 4] = [
    Client { name: "Claude Code", id: "claude" },
    Client { name: "OpenCode", id: "opencode" },
    Client { name: "Codex", id: "codex" },
    Client { name: "Factory Droid", id: "droid" },
];

pub fn run(inv: &Invocation) -> i32 {
    match inv.path.get(1).copied() {
        Some("add" | "update") => install_action(opt_arg(inv, 0)),
        Some("remove") => remove_action(opt_arg(inv, 0)),
        _ => status_action(),
    }
}

/// `claudeConfigHome()`.
fn claude_config_home() -> String {
    match std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|v| !v.is_empty()) {
        Some(dir) => resolve(&dir),
        None => join(&[&home(), ".claude"]),
    }
}

impl Client {
    fn detect(&self) -> bool {
        match self.id {
            "droid" => exists(&join(&[&home(), ".factory"])) && command_exists("droid"),
            id => command_exists(id),
        }
    }

    fn is_installed(&self) -> bool {
        match self.id {
            "claude" => exists(&join(&[&claude_config_home(), "plugins", "cache", "grepmax", "grepmax"])),
            "opencode" => exists(&join(&[&home(), ".config", "opencode", "tool", "gmax.ts"])),
            "codex" => {
                let p = install_codex::agents_path();
                exists(&p) && read(&p).is_ok_and(|text| text.contains("gmax"))
            }
            _ => exists(&join(&[&home(), ".factory", "skills", "gmax", "SKILL.md"])),
        }
    }

    fn install(&self) -> Result<(), Stop> {
        match self.id {
            "claude" => {
                install_claude::install();
                Ok(())
            }
            "opencode" => {
                install_opencode::install();
                Ok(())
            }
            "codex" => install_codex::install(),
            _ => install_droid::install(),
        }
    }

    fn uninstall(&self) -> Result<(), Stop> {
        match self.id {
            "claude" => {
                let cache = join(&[&claude_config_home(), "plugins", "cache", "grepmax"]);
                if exists(&cache) {
                    rm_rf(&cache)?;
                }
                let _ = Command::new("claude")
                    .args(["plugin", "marketplace", "remove", "grepmax"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                log("✅ Removed Claude Code plugin.");
                Ok(())
            }
            "opencode" => {
                install_opencode::uninstall();
                Ok(())
            }
            "codex" => install_codex::uninstall(),
            _ => install_droid::uninstall(),
        }
    }
}

/// A caught installer error's `err.message`.
fn message(e: &JsError) -> &str {
    &e.message
}

/// `installAll()`: how many clients installed, or `process.exit` from one.
pub fn install_all() -> Result<usize, i32> {
    log("gmax plugin add — detecting clients...\n");
    let mut installed = 0;
    for client in &CLIENTS {
        if !client.detect() {
            log(&format!("  skip  {} — not found", client.name));
            continue;
        }
        match client.install() {
            Ok(()) => installed += 1,
            Err(Stop::Throw(e)) => error(&format!("  FAIL  {} — {}", client.name, message(&e))),
            Err(Stop::Exit(code)) => return Err(code),
        }
    }
    if installed == 0 {
        log("\nNo supported clients found. Install one of: claude, opencode, codex, droid");
    } else {
        log(&format!("\n{installed} plugin(s) installed."));
    }
    Ok(installed)
}

fn unknown(id: &str) -> i32 {
    error(&format!("Unknown client: {id}"));
    error(&format!("Available: {}", CLIENTS.iter().map(|c| c.id).collect::<Vec<_>>().join(", ")));
    1
}

/// `installAction(clientArg)`.
fn install_action(client_arg: Option<&str>) -> i32 {
    let only = client_arg.filter(|id| !id.is_empty() && *id != "all");
    let Some(id) = only else {
        return match install_all() {
            Ok(_) => exit_code(),
            Err(code) => code,
        };
    };
    let Some(client) = CLIENTS.iter().find(|c| c.id == id) else { return unknown(id) };
    if !client.detect() {
        error(&format!("{} not found on this system", client.name));
        return 1;
    }
    super::install_util::finish(client.install())
}

/// The `remove` subcommand.
fn remove_action(client_arg: Option<&str>) -> i32 {
    if let Some(id) = client_arg.filter(|id| !id.is_empty() && *id != "all") {
        let Some(client) = CLIENTS.iter().find(|c| c.id == id) else { return unknown(id) };
        if let Err(Stop::Throw(e)) = client.uninstall() {
            error(&format!("Failed: {}", message(&e)));
        }
        return exit_code();
    }
    let installed: Vec<&Client> = CLIENTS.iter().filter(|c| c.is_installed()).collect();
    if installed.is_empty() {
        log("No gmax plugins currently installed.");
        return exit_code();
    }
    for client in &installed {
        if let Err(Stop::Throw(e)) = client.uninstall() {
            error(&format!("  FAIL  {} — {}", client.name, message(&e)));
        }
    }
    log(&format!("\n{} plugin(s) removed.", installed.len()));
    exit_code()
}

/// `statusAction()`, for a bare `gmax plugin`.
fn status_action() -> i32 {
    log("gmax plugins\n");
    for client in &CLIENTS {
        let detected = client.detect();
        let status = if client.is_installed() {
            "✅ installed"
        } else if detected {
            "—  not installed"
        } else {
            "—  not found"
        };
        log(&format!("  {:<16} {status}", client.name));
    }
    log("\nCommands:");
    log("  gmax plugin add               Install all detected clients");
    log("  gmax plugin add <client>      Install a specific client");
    log("  gmax plugin update            Update all detected clients");
    log("  gmax plugin update <client>   Update a specific client");
    log("  gmax plugin remove            Remove all installed plugins");
    log("  gmax plugin remove <client>   Remove a specific plugin");
    exit_code()
}
