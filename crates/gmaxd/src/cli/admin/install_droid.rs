//! `src/commands/droid.ts`: `gmax install-droid` registers native session
//! hooks and writes the skill under `~/.factory` and merges the hooks into its
//! settings.json; `gmax uninstall-droid` takes back only gmax's entries.

use super::install_util::{exists, home, join, js_trim, load_skill, mkdirp, parse_json, read, truthy, write, JsError, Stop};
use crate::cli::out::{log, warn};
use serde_json::{json, Value};

// SHA-256 of the two retired templates, with the installation path normalized.
const LEGACY_START: &str = "bb9d2dff7a4690437dc90758e3042eb53bafc042c16f8c72c6be95d5657c9e3c";
const LEGACY_STOP: &str = "07f2d88380fd97482556b84c336b822edf2ddccbd00962084c8b2b8c729071d9";

const EVENTS: [(&str, &str, &str); 2] = [
    ("SessionStart", "gmax_start.js", "gmax hook droid-start"),
    ("SessionEnd", "gmax_stop.js", "gmax hook droid-stop"),
];

pub fn install_cmd() -> i32 {
    super::install_util::finish(install())
}

pub fn uninstall_cmd() -> i32 {
    super::install_util::finish(uninstall())
}

/// `resolveDroidRoot()`.
pub fn droid_root() -> Result<String, JsError> {
    let root = join(&[&home(), ".factory"]);
    if !exists(&root) {
        return Err(JsError::error(format!("Factory Droid directory not found at {root}. Run Factory Droid once to initialize.")));
    }
    Ok(root)
}

/// `writeFileIfChanged(filePath, content)`.
fn write_if_changed(file: &str, content: &str) -> Result<(), JsError> {
    mkdirp(&super::install_util::dirname(file))?;
    let already = if exists(file) { Some(read(file)?) } else { None };
    if already.as_deref() != Some(content) {
        write(file, content)?;
    }
    Ok(())
}

/// `line.replace(/^\s*\/\/.*$/, "")`: `.` stops at a line terminator and
/// `$` is the end of the line's text, so a comment ending in `\r` stays.
fn strip_comment(line: &str) -> &str {
    let rest = line.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if rest.starts_with("//") && !rest.contains(['\r', '\u{2028}', '\u{2029}']) { "" } else { line }
}

/// `loadSettings(settingsPath)` with `parseJsonWithComments`.
fn load_settings(settings_path: &str) -> Result<Value, JsError> {
    if !exists(settings_path) {
        return Ok(json!({}));
    }
    let raw = read(settings_path)?;
    let stripped = raw.split('\n').map(strip_comment).collect::<Vec<_>>().join("\n");
    if js_trim(&stripped).is_empty() {
        return Ok(json!({}));
    }
    parse_json(&stripped).map_err(|e| {
        JsError::error(format!(
            "Refusing to touch {settings_path}: it contains invalid JSON ({}). Fix or remove the file, then re-run.",
            e.message
        ))
    })
}

// Only edit commands owned by this integration, even when the same entry
// also contains user commands. Keep unrelated matchers and events intact.
fn reconcile(settings: &mut Value, dir: &str, install: bool) -> Result<bool, JsError> {
    let obj = settings.as_object_mut().ok_or_else(|| JsError::error("Expected a Droid settings object"))?;
    if !truthy(obj.get("hooks")) {
        if !install { return Ok(false); }
        obj.insert("hooks".into(), json!({}));
    }
    let events = obj.get_mut("hooks").and_then(Value::as_object_mut)
        .ok_or_else(|| JsError::error("Expected a Droid hooks object"))?;
    let mut changed = false;
    for (event, script, command) in EVENTS {
        if !install && !events.contains_key(event) { continue; }
        let entries = events.entry(event).or_insert_with(|| json!([])).as_array_mut()
            .ok_or_else(|| JsError::error(format!("Expected an array for {event}")))?;
        let old = format!("node \"{}\"", join(&[dir, script]));
        let mut found = false;
        let mut removed = false;
        entries.retain_mut(|entry| {
            let matcher = entry.get("matcher").filter(|m| !m.is_null());
            if (event == "SessionStart" && matcher.and_then(Value::as_str) != Some("startup|resume"))
                || (event == "SessionEnd" && matcher.is_some()) { return true; }
            let Some(hooks) = entry.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let before = hooks.len();
            hooks.retain_mut(|hook| {
                if hook.get("type").is_some_and(|t| t.as_str() != Some("command")) { return true; }
                let Some(cmd) = hook.get("command").and_then(Value::as_str) else { return true };
                if cmd != command && cmd != old { return true; }
                if !install || found {
                    removed = true;
                    return false;
                }
                found = true;
                if cmd != command {
                    hook["command"] = json!(command);
                    changed = true;
                }
                true
            });
            before == 0 || !hooks.is_empty()
        });
        changed |= removed;
        if install && !found {
            let mut entry = json!({});
            if event == "SessionStart" { entry["matcher"] = json!("startup|resume"); }
            entry["hooks"] = json!([{"type":"command", "command":command, "timeout":10}]);
            entries.push(entry);
            changed = true;
        } else if removed && entries.is_empty() {
            events.shift_remove(event);
        }
    }
    if changed && events.is_empty() { obj.shift_remove("hooks"); }
    Ok(changed)
}

// Never recursively delete a user hook directory or remove a customized
// script. Clean up only after settings have been saved successfully.
fn retire_scripts(dir: &str, settings: &Value) {
    use sha2::{Digest, Sha256};
    use std::fs;
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) { return; }
    let remaining = settings.to_string();
    for (_, script, _) in EVENTS {
        let path = join(&[dir, script]);
        if remaining.contains(script) || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() < 65536) {
            continue;
        }
        let Ok(mut text) = fs::read_to_string(&path) else { continue };
        let expected = if script == "gmax_start.js" {
            let Some((prefix, tail)) = text.split_once("const BIN = \"") else { continue };
            let Some((_, rest)) = tail.split_once("\";\n") else { continue };
            text = format!("{prefix}const BIN = \"@GMAX_BIN@\";\n{rest}");
            LEGACY_START
        } else { LEGACY_STOP };
        let digest: String = Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        if digest == expected {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(dir);
}

/// `installPlugin()`.
pub fn install() -> Result<(), Stop> {
    let root = droid_root()?;
    let settings_path = join(&[&root, "settings.json"]);
    let mut settings = load_settings(&settings_path)?;
    let hooks_dir = join(&[&root, "hooks", "gmax"]);
    let skills_dir = join(&[&root, "skills", "gmax"]);
    reconcile(&mut settings, &hooks_dir, true)?;
    settings["enableHooks"] = json!(true);
    settings["allowBackgroundProcesses"] = json!(true);
    let skill = load_skill(&["---", "name: gmax", "description: Semantic code search.", "---", "", "Use `gmax \"query\" --agent` for semantic search."]);
    write_if_changed(&join(&[&skills_dir, "SKILL.md"]), js_trim(&skill))?;

    save_settings(&settings_path, &settings)?;
    retire_scripts(&hooks_dir, &settings);
    log("✅ gmax installed for Factory Droid (Hooks + Skill)");
    Ok(())
}

/// `saveSettings(settingsPath, settings)`.
fn save_settings(settings_path: &str, settings: &Value) -> Result<(), JsError> {
    mkdirp(&super::install_util::dirname(settings_path))?;
    write(settings_path, &super::jsobj::js_pretty(settings))
}

/// `uninstallPlugin()`.
pub fn uninstall() -> Result<(), Stop> {
    let root = droid_root()?;
    let hooks_dir = join(&[&root, "hooks", "gmax"]);
    let skills_dir = join(&[&root, "skills", "gmax"]);
    let settings_path = join(&[&root, "settings.json"]);
    if std::fs::symlink_metadata(&skills_dir).is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_file(join(&[&skills_dir, "SKILL.md"]));
        let _ = std::fs::remove_dir(&skills_dir);
    }
    let cleaned = load_settings(&settings_path).and_then(|mut settings| {
        if reconcile(&mut settings, &hooks_dir, false)? {
            save_settings(&settings_path, &settings)?;
            log("✅ Removed gmax hooks from settings.json");
        }
        retire_scripts(&hooks_dir, &settings);
        Ok(())
    });
    if let Err(e) = cleaned {
        warn(&format!("⚠️  Skipped settings cleanup: {}", e.message));
    }
    log("✅ gmax removed from Factory Droid");
    Ok(())
}
