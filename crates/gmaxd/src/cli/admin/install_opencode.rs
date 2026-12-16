//! `src/commands/opencode.ts`: `gmax install-opencode` writes the gmax tool
//! shim and the session plugin under `~/.config/opencode` and drops a stale
//! MCP entry; `gmax uninstall-opencode` removes them. Both print a failure
//! and still exit 0.

use super::install_util::{dirname, exists, home, join, mkdirp, parse_json, read, resolve_gmax_bin, truthy, unlink, write, JsError};
use crate::cli::out::{error, log};
use serde_json::Value;

// Keep the generated host code identical in the Rust and reference installers.
fn adapter(bin: &str, body: &str) -> String {
    let quoted = serde_json::to_string(bin).expect("string");
    include_str!("opencode-common.txt").replace("@GMAX_BIN@", &quoted) + "\n" + body
}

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
    // Keep the managed entry across direct upgrades and rollbacks.
    let gmax_bin = crate::assets::current().and_then(|p| p.direct_entry())
        .map(|entry| entry.to_string_lossy().into_owned())
        .unwrap_or_else(|| resolve_gmax_bin(false));
    log(&format!("   Resolved gmax binary: {gmax_bin}"));
    let tool = tool_path();
    mkdirp(&dirname(&tool))?;
    write(&tool, &adapter(&gmax_bin, include_str!("opencode-tool.txt")))?;
    log(&format!("✅ Created tool shim at {tool}"));
    let plugin = plugin_path();
    mkdirp(&dirname(&plugin))?;
    write(&plugin, &adapter(&gmax_bin, include_str!("opencode-plugin.txt")))?;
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
