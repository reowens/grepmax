//! `src/commands/codex.ts`: `gmax install-codex` registers the MCP server
//! through `codex mcp` and keeps the skill as a marked block in Codex's
//! AGENTS.md; `uninstallCodex` (reached through `gmax plugin remove`)
//! takes both back.

use super::install_util::{dirname, exists, js_trim, load_skill, mkdirp, parse_json, read, resolve, write, JsError, Stop};
use crate::cli::out::{error, log};
use crate::cli::store_access::js_string;
use serde_json::{json, Value};
use std::process::{Command, Stdio};

const SKILL_START: &str = "<!-- gmax:start -->";
const SKILL_END: &str = "<!-- gmax:end -->";

pub fn run() -> i32 {
    super::install_util::finish(install())
}

/// `codexAgentsPath()`.
pub fn agents_path() -> String {
    let home = match std::env::var("CODEX_HOME").ok().filter(|v| !v.is_empty()) {
        Some(dir) => resolve(&dir),
        None => super::install_util::join(&[&super::install_util::home(), ".codex"]),
    };
    super::install_util::join(&[&home, "AGENTS.md"])
}

/// `execAsync(cmd, { shell })`: stdout, or Node's "Command failed" error.
fn exec(cmd: &str) -> Result<String, JsError> {
    let shell = std::env::var("SHELL").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let out = Command::new(&shell).arg("-c").arg(cmd).stdin(Stdio::null()).output().map_err(|e| JsError::error(format!("spawn {shell} {e}")))?;
    if !out.status.success() {
        return Err(JsError::error(format!("Command failed: {cmd}\n{}", String::from_utf8_lossy(&out.stderr))));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The byte ranges `ownedSkillBlocks()` matches: a start marker through
/// the first end marker after it, unless another start marker comes first.
fn owned_blocks(content: &str) -> Vec<(usize, usize)> {
    let mut blocks = vec![];
    let mut pos = 0;
    while let Some(s) = content[pos..].find(SKILL_START).map(|i| pos + i) {
        let body = s + SKILL_START.len();
        let Some(e) = content[body..].find(SKILL_END).map(|i| body + i) else { break };
        match content[body..e].find(SKILL_START) {
            Some(i) => pos = body + i,
            None => {
                blocks.push((s, e + SKILL_END.len()));
                pos = e + SKILL_END.len();
            }
        }
    }
    blocks
}

/// `content.replace(ownedSkillBlocks(), f)` with the i-th match replaced by
/// `f(i)`.
fn replace_blocks(content: &str, blocks: &[(usize, usize)], f: impl Fn(usize) -> String) -> String {
    let mut out = String::new();
    let mut last = 0;
    for (i, (s, e)) in blocks.iter().enumerate() {
        out.push_str(&content[last..*s]);
        out.push_str(&f(i));
        last = *e;
    }
    out.push_str(&content[last..]);
    out
}

/// `writeSkillToAgents(skill)`.
fn write_skill_to_agents(skill: &str) -> Result<(), JsError> {
    let agents = agents_path();
    mkdirp(&dirname(&agents))?;
    let block = format!("{SKILL_START}\n{}\n{SKILL_END}", js_trim(skill));
    if !exists(&agents) {
        return write(&agents, &block);
    }
    let content = read(&agents)?;
    let blocks = owned_blocks(&content);
    if !blocks.is_empty() {
        return write(&agents, &replace_blocks(&content, &blocks, |i| if i == 0 { block.clone() } else { String::new() }));
    }
    let separator = if content.ends_with("\n\n") { "" } else if content.ends_with('\n') { "\n" } else { "\n\n" };
    write(&agents, &format!("{content}{separator}{block}"))
}

/// `installPlugin()`: any failure prints and ends the process with 1.
pub fn install() -> Result<(), Stop> {
    match try_install() {
        Ok(()) => Ok(()),
        Err(e) => {
            error(&format!("❌ Error installing Codex plugin: {}", e.text()));
            Err(Stop::Exit(1))
        }
    }
}

fn try_install() -> Result<(), JsError> {
    let servers = parse_json(&exec("codex mcp list --json")?)?;
    let bad = || JsError::error("Unexpected Codex MCP inventory; configuration preserved");
    let Value::Array(servers) = servers else { return Err(bad()) };
    if servers.iter().any(|s| !s.get("name").is_some_and(Value::is_string) || !s.is_object()) {
        return Err(bad());
    }
    let existing = servers.iter().find(|s| s.get("name").and_then(Value::as_str) == Some("gmax"));
    if let Some(existing) = existing {
        let transport = existing.get("transport");
        let stdio = transport.and_then(|t| t.get("type")).and_then(Value::as_str) == Some("stdio");
        let differs = !stdio || {
            let t = transport.unwrap();
            let command = t.get("command").map(js_string).unwrap_or_else(|| "undefined".into());
            !crate::sys::process::named_gmax(&command) || t.get("args") != Some(&json!(["mcp"]))
        };
        if differs {
            return Err(JsError::error("Existing gmax MCP launch differs; review it before replacing"));
        }
    } else {
        exec("codex mcp add gmax -- gmax mcp")?;
    }
    log("✅ gmax MCP registration ready (existing options preserved)");
    let skill = load_skill(&[
        "---",
        "name: gmax",
        "description: Semantic code search. Use alongside grep - grep for exact strings, gmax for concepts.",
        "---",
        "",
        "Use `gmax \"query\" --agent` for semantic search.",
    ]);
    write_skill_to_agents(&skill)?;
    log(&format!("✅ gmax skill instructions written to {}", agents_path()));
    Ok(())
}

/// `uninstallPlugin()`: its file errors are thrown to the caller.
pub fn uninstall() -> Result<(), Stop> {
    let agents = agents_path();
    if exec("codex mcp remove gmax").is_ok() {
        log("✅ gmax MCP tool removed");
    }
    if exists(&agents) {
        let content = read(&agents)?;
        let blocks = owned_blocks(&content);
        if !blocks.is_empty() {
            write(&agents, &replace_blocks(&content, &blocks, |_| String::new()))?;
            log("✅ gmax instructions removed from AGENTS.md");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_marker_ends_an_earlier_unclosed_block() {
        let text = format!("a{SKILL_START}x{SKILL_START}y{SKILL_END}b{SKILL_START}z{SKILL_END}");
        let blocks = owned_blocks(&text);
        let got: Vec<&str> = blocks.iter().map(|(s, e)| &text[*s..*e]).collect();
        assert_eq!(got, vec![format!("{SKILL_START}y{SKILL_END}"), format!("{SKILL_START}z{SKILL_END}")]);
    }
}
