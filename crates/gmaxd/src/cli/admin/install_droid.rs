//! `src/commands/droid.ts`: `gmax install-droid` writes the daemon hook
//! scripts and the skill under `~/.factory` and merges the hooks into its
//! settings.json; `gmax uninstall-droid` takes back only gmax's entries.

use super::install_util::{exists, home, join, js_string_of, js_trim, load_skill, mkdirp, parse_json, read, resolve_gmax_bin, rm_rf, truthy, write, JsError, Stop};
use crate::cli::out::{log, warn};
use serde_json::{json, Map, Value};

const START_SCRIPT: &str = r##"const { execFileSync } = require("child_process");
const fs = require("fs");
const path = require("path");
const os = require("os");

const BIN = "@GMAX_BIN@";

function resolveGmax() {
  if (fs.existsSync(BIN)) return BIN;
  try {
    return require("child_process").execSync("which gmax", { encoding: "utf-8" }).trim();
  } catch { return null; }
}

function isProjectRegistered() {
  try {
    const projectsPath = path.join(os.homedir(), ".gmax", "projects.json");
    const projects = JSON.parse(fs.readFileSync(projectsPath, "utf-8"));
    const cwd = process.cwd();
    return projects.some((p) => cwd.startsWith(p.root));
  } catch { return false; }
}

const bin = resolveGmax();
if (bin && isProjectRegistered() && process.env.GMAX_NO_DAEMON !== "1") {
  try { execFileSync(bin, ["watch", "--daemon", "-b"], { timeout: 5000, stdio: "ignore" }); } catch {}
}"##;

const STOP_SCRIPT: &str = r##"const { execFileSync } = require("child_process");
try { execFileSync("gmax", ["watch", "stop", "--all"], { stdio: "ignore", timeout: 5000 }); } catch {}"##;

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

/// `v[key]` on a value that is not null or undefined.
fn prop(v: &Value, key: &str) -> Option<Value> {
    match v {
        Value::Object(m) => m.get(key).cloned(),
        Value::Array(a) => key.parse::<usize>().ok().and_then(|i| a.get(i).cloned()),
        Value::String(s) => key.parse::<usize>().ok().and_then(|i| s.encode_utf16().nth(i)).map(|u| Value::String(String::from_utf16_lossy(&[u]))),
        _ => None,
    }
}

/// `v[key]`, throwing as V8 does when `v` is null or undefined.
fn read_prop(v: Option<&Value>, key: &str) -> Result<Option<Value>, JsError> {
    match v {
        None => Err(JsError::type_error(format!("Cannot read properties of undefined (reading '{key}')"))),
        Some(Value::Null) => Err(JsError::type_error(format!("Cannot read properties of null (reading '{key}')"))),
        Some(v) => Ok(prop(v, key)),
    }
}

/// `obj[key] = value` in strict mode on a value that is not an object.
fn cannot_create(key: &str, on: &Value) -> JsError {
    JsError::type_error(format!("Cannot create property '{key}' on {} '{}'", super::install_util::js_type(on), js_string_of(on)))
}

/// `mergeHooks(existing, incoming)`: incoming entries whose first command
/// is not already present are appended to their event.
fn merge_hooks(existing: Option<&Value>, incoming: Vec<(&str, Value)>) -> Result<Value, JsError> {
    let mut merged = if truthy(existing) { existing.cloned().unwrap() } else { json!({}) };
    for (event, entry) in incoming {
        let current_value = prop(&merged, event);
        let mut current = match current_value {
            Some(Value::Array(a)) => a,
            v if truthy(v.as_ref()) => return Err(JsError::type_error("current.some is not a function")),
            _ => vec![],
        };
        let cmd = entry["hooks"][0]["command"].clone();
        let mut present = false;
        for c in &current {
            let hooks = read_prop(Some(c), "hooks")?;
            let first = read_prop(hooks.as_ref(), "0")?;
            if read_prop(first.as_ref(), "command")?.as_ref() == Some(&cmd) {
                present = true;
                break;
            }
        }
        if !present {
            current.push(entry);
        }
        match &mut merged {
            Value::Object(m) => {
                m.insert(event.to_string(), Value::Array(current));
            }
            Value::Array(_) => {}
            other => return Err(cannot_create(event, other)),
        }
    }
    Ok(merged)
}

/// `installPlugin()`.
pub fn install() -> Result<(), Stop> {
    let root = droid_root()?;
    let settings_path = join(&[&root, "settings.json"]);
    let mut settings = load_settings(&settings_path)?;
    let gmax_bin = resolve_gmax_bin(true);
    let hooks_dir = join(&[&root, "hooks", "gmax"]);
    let skills_dir = join(&[&root, "skills", "gmax"]);
    let start_js = join(&[&hooks_dir, "gmax_start.js"]);
    let stop_js = join(&[&hooks_dir, "gmax_stop.js"]);
    write_if_changed(&start_js, &START_SCRIPT.replace("@GMAX_BIN@", &gmax_bin))?;
    write_if_changed(&stop_js, STOP_SCRIPT)?;
    let skill = load_skill(&["---", "name: gmax", "description: Semantic code search.", "---", "", "Use `gmax \"query\" --agent` for semantic search."]);
    write_if_changed(&join(&[&skills_dir, "SKILL.md"]), js_trim(&skill))?;

    let command = |script: &str| json!({ "type": "command", "command": format!("node \"{script}\""), "timeout": 10 });
    let incoming = vec![
        ("SessionStart", json!({ "matcher": "startup|resume", "hooks": [command(&start_js)] })),
        ("SessionEnd", json!({ "hooks": [command(&stop_js)] })),
    ];
    match &mut settings {
        Value::Object(m) => {
            m.insert("enableHooks".into(), Value::Bool(true));
            m.insert("allowBackgroundProcesses".into(), Value::Bool(true));
            let merged = merge_hooks(m.get("hooks"), incoming)?;
            m.insert("hooks".into(), merged);
        }
        Value::Array(_) => {
            merge_hooks(None, incoming)?;
        }
        Value::Null => return Err(JsError::type_error("Cannot set properties of null (setting 'enableHooks')").into()),
        other => return Err(cannot_create("enableHooks", other).into()),
    }
    save_settings(&settings_path, &settings)?;
    log("✅ gmax installed for Factory Droid (Hooks + Skill)");
    Ok(())
}

/// `saveSettings(settingsPath, settings)`.
fn save_settings(settings_path: &str, settings: &Value) -> Result<(), JsError> {
    mkdirp(&super::install_util::dirname(settings_path))?;
    write(settings_path, &super::jsobj::js_pretty(settings))
}

/// `isGmaxHookEntry(entry, hooksDir)`.
fn is_gmax_entry(entry: &Value, hooks_dir: &str) -> Result<bool, JsError> {
    if entry.is_null() {
        return Err(JsError::type_error("Cannot read properties of null (reading 'hooks')"));
    }
    let list = match prop(entry, "hooks") {
        None | Some(Value::Null) => return Ok(false),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(JsError::type_error("_a.some is not a function")),
    };
    for h in &list {
        if h.is_null() {
            return Err(JsError::type_error("Cannot read properties of null (reading 'command')"));
        }
        let hit = match prop(h, "command") {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => s.contains(hooks_dir),
            Some(Value::Array(items)) => items.iter().any(|i| i.as_str() == Some(hooks_dir)),
            Some(_) => return Err(JsError::type_error("_a.includes is not a function")),
        };
        if hit {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `entries.filter((e) => !isGmaxHookEntry(e, hooksDir))`.
fn kept_entries(entries: &Value, hooks_dir: &str) -> Result<(Vec<Value>, bool), JsError> {
    let Value::Array(list) = entries else { return Err(JsError::type_error("entries.filter is not a function")) };
    let mut kept = vec![];
    for e in list {
        if !is_gmax_entry(e, hooks_dir)? {
            kept.push(e.clone());
        }
    }
    let changed = kept.len() != list.len();
    Ok((kept, changed))
}

/// `removeGmaxHooks(settings, hooksDir)`: whether any entry went.
fn remove_gmax_hooks(settings: &mut Value, hooks_dir: &str) -> Result<bool, JsError> {
    let m = match settings {
        Value::Null => return Err(JsError::type_error("Cannot read properties of null (reading 'hooks')")),
        Value::Object(m) => m,
        _ => return Ok(false),
    };
    if !truthy(m.get("hooks")) {
        return Ok(false);
    }
    let mut changed = false;
    let empty = match m.get_mut("hooks").unwrap() {
        Value::Object(events) => {
            let mut out = Map::new();
            for (event, entries) in events.iter() {
                let (kept, gone) = kept_entries(entries, hooks_dir)?;
                changed |= gone;
                if !kept.is_empty() {
                    out.insert(event.clone(), Value::Array(kept));
                }
            }
            *events = out;
            events.is_empty()
        }
        Value::Array(slots) => {
            // Deleting an index leaves a hole, which JSON writes as null.
            let mut holes = 0;
            for slot in slots.iter_mut() {
                let (kept, gone) = kept_entries(slot, hooks_dir)?;
                changed |= gone;
                if kept.is_empty() {
                    *slot = Value::Null;
                    holes += 1;
                } else {
                    *slot = Value::Array(kept);
                }
            }
            holes == slots.len()
        }
        Value::String(_) => return Err(JsError::type_error("entries.filter is not a function")),
        _ => true,
    };
    if empty {
        m.shift_remove("hooks");
    }
    Ok(changed)
}

/// `uninstallPlugin()`.
pub fn uninstall() -> Result<(), Stop> {
    let root = droid_root()?;
    let hooks_dir = join(&[&root, "hooks", "gmax"]);
    let skills_dir = join(&[&root, "skills", "gmax"]);
    let settings_path = join(&[&root, "settings.json"]);
    if exists(&hooks_dir) {
        rm_rf(&hooks_dir)?;
    }
    if exists(&skills_dir) {
        rm_rf(&skills_dir)?;
    }
    if exists(&settings_path) {
        let cleaned = load_settings(&settings_path).and_then(|mut settings| {
            if remove_gmax_hooks(&mut settings, &hooks_dir)? {
                save_settings(&settings_path, &settings)?;
                log("✅ Removed gmax hooks from settings.json");
            }
            Ok(())
        });
        if let Err(e) = cleaned {
            warn(&format!("⚠️  Skipped settings cleanup: {}", e.message));
        }
    }
    log("✅ gmax removed from Factory Droid");
    Ok(())
}
