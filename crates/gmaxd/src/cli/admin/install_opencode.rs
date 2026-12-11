//! `src/commands/opencode.ts`: `gmax install-opencode` writes the gmax tool
//! shim and the daemon plugin under `~/.config/opencode` and drops a stale
//! MCP entry; `gmax uninstall-opencode` removes them. Both print a failure
//! and still exit 0.

use super::install_util::{dirname, exists, home, join, mkdirp, parse_json, read, resolve_gmax_bin, truthy, unlink, write, JsError};
use crate::cli::out::{error, log};
use serde_json::Value;

const SHIM: &str = r##"
import { tool } from "@opencode-ai/plugin";
import { existsSync, realpathSync, readFileSync } from "node:fs";
import { resolve, dirname, join } from "node:path";
import { execFileSync } from "node:child_process";

// Resolve gmax binary and SKILL dynamically from the installed package.
// This means npm install -g grepmax@latest automatically updates the SKILL
// without needing to re-run gmax install-opencode.
const _gmax = (() => {
  // Binary: try hardcoded path, fall back to which
  let bin = "@GMAX_BIN@";
  if (!existsSync(bin)) {
    try {
      bin = execFileSync("which gmax", { encoding: "utf-8" }).trim();
    } catch {
      return { bin: "gmax", skill: "Semantic code search. Run: gmax 'query' --agent" };
    }
  }

  // SKILL: read from package root
  try {
    const root = resolve(dirname(realpathSync(bin)), "..");
    const skillPath = join(root, "plugins", "grepmax", "skills", "grepmax", "SKILL.md");
    return { bin, skill: readFileSync(skillPath, "utf-8") };
  } catch {
    return { bin, skill: "Semantic code search. Run: gmax 'query' --agent" };
  }
})();

export default tool({
  description: _gmax.skill,
  args: {
    argv: tool.schema.array(tool.schema.string())
      .describe("Arguments for gmax, e.g. ['search', 'user auth', '--agent']")
  },
  async execute({ argv }) {
    try {
      // @ts-ignore
      const out = await Bun.spawn([_gmax.bin, ...argv], { stdout: "pipe" }).stdout;
      const text = await new Response(out).text();
      if (text.includes("Indexing") || text.includes("Building") || text.includes("Syncing")) {
        return `WARN: The index is currently updating.

Output so far:
${text.trim()}

Please wait for indexing to complete before searching.`;
      }
      return text.trim();
    } catch (err) {
       return `Error running gmax: ${err}`;
    }
  },
})"##;

const PLUGIN: &str = r##"import { existsSync, readFileSync, realpathSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join, resolve, dirname } from "node:path";
import { homedir } from "node:os";

function resolveGmaxBin() {
  const hardcoded = "@GMAX_BIN@";
  if (existsSync(hardcoded)) return hardcoded;
  try {
    return execFileSync("which gmax", { encoding: "utf-8" }).trim();
  } catch {
    return null;
  }
}

function isProjectRegistered() {
  try {
    const projectsPath = join(homedir(), ".gmax", "projects.json");
    const projects = JSON.parse(readFileSync(projectsPath, "utf-8"));
    const cwd = process.cwd();
    return projects.some((p) => cwd.startsWith(p.root));
  } catch {
    return false;
  }
}

function startDaemon() {
  if (process.env.GMAX_NO_DAEMON === "1") return;
  const bin = resolveGmaxBin();
  if (!bin || !isProjectRegistered()) return;
  try {
    execFileSync(bin, ["watch", "--daemon", "-b"], {
      timeout: 5000,
      stdio: "ignore",
    });
  } catch {}
}

export const GmaxPlugin = async () => {
  startDaemon();

  return {
    "session.created": async () => {
      startDaemon();
    },
  };
};
"##;

fn opencode_path(parts: &[&str]) -> String {
    let base = join(&[&home(), ".config", "opencode"]);
    join(&[&[base.as_str()], parts].concat())
}

fn tool_path() -> String {
    opencode_path(&["tool", "gmax.ts"])
}

fn plugin_path() -> String {
    opencode_path(&["plugins", "gmax.ts"])
}

fn legacy_plugin_path() -> String {
    opencode_path(&["plugin", "gmax.ts"])
}

fn config_path() -> String {
    opencode_path(&["opencode.json"])
}

pub fn install_cmd() -> i32 {
    install();
    0
}

pub fn uninstall_cmd() -> i32 {
    uninstall();
    0
}

/// `JSON.parse(text || "{}")`, then whether `config.mcp?.gmax` was set and
/// is now deleted.
fn drop_mcp_entry(text: &str) -> Result<Option<Value>, JsError> {
    let mut config = parse_json(if text.is_empty() { "{}" } else { text })?;
    if config.is_null() {
        return Err(JsError::type_error("Cannot read properties of null (reading 'mcp')"));
    }
    let Some(Value::Object(mcp)) = config.get_mut("mcp") else { return Ok(None) };
    if !truthy(mcp.get("gmax")) {
        return Ok(None);
    }
    mcp.shift_remove("gmax");
    Ok(Some(config))
}

/// `install()`.
pub fn install() {
    if let Err(e) = try_install() {
        error(&format!("❌ Installation failed: {}", e.inspect()));
    }
}

fn try_install() -> Result<(), JsError> {
    let legacy = legacy_plugin_path();
    if exists(&legacy) && unlink(&legacy).is_ok() {
        log(&format!("Deleted legacy plugin at {legacy}"));
    }
    let gmax_bin = resolve_gmax_bin(false);
    log(&format!("   Resolved gmax binary: {gmax_bin}"));
    let tool = tool_path();
    mkdirp(&dirname(&tool))?;
    write(&tool, &SHIM.replace("@GMAX_BIN@", &gmax_bin))?;
    log(&format!("✅ Created tool shim at {tool}"));
    let plugin = plugin_path();
    mkdirp(&dirname(&plugin))?;
    write(&plugin, &PLUGIN.replace("@GMAX_BIN@", &gmax_bin))?;
    log(&format!("✅ Created plugin at {plugin}"));
    let config = config_path();
    if exists(&config) {
        let cleaned = read(&config).and_then(|text| drop_mcp_entry(&text)).and_then(|updated| match updated {
            Some(c) => write(&config, &super::jsobj::js_pretty(&c)).map(|_| true),
            None => Ok(false),
        });
        if let Ok(true) = cleaned {
            log(&format!("✅ Removed stale MCP registration from {config}"));
        }
    }
    Ok(())
}

/// `uninstall()`.
pub fn uninstall() {
    if let Err(e) = try_uninstall() {
        error(&format!("❌ Uninstall failed: {}", e.inspect()));
    }
}

fn try_uninstall() -> Result<(), JsError> {
    for (path, done) in [(tool_path(), "✅ Removed tool shim."), (plugin_path(), "✅ Removed plugin."), (legacy_plugin_path(), "✅ Cleaned up legacy plugin.")] {
        if exists(&path) {
            unlink(&path)?;
            log(done);
        }
    }
    let config = config_path();
    if exists(&config) {
        if let Some(c) = drop_mcp_entry(&read(&config)?)? {
            write(&config, &super::jsobj::js_pretty(&c))?;
            log("✅ Removed MCP registration.");
        }
    }
    Ok(())
}
