//! `gmax repair` (`src/commands/repair.ts`): the schema status of the shared
//! `chunks` table, and `--fts` and `--rebuild` through the daemon's
//! `fts-build` and `repair-v2`. The status probe opens the store in-process
//! as Node's `VectorDB` does; a table Lance cannot open fails with the error
//! chain worded as LanceDB's Node binding words it.

use super::globalcfg::read_global_config;
use super::js_str;
use crate::cli::commands::flag;
use crate::cli::footer::truthy;
use crate::cli::ipc;
use crate::cli::out::{error, log, to_fixed, warn};
use crate::cli::parse::Invocation;
use crate::cli::project::list_projects;
use crate::cli::store_access::{daemon_bypassed, js_string};
use crate::daemon::commands::llm::js;
use serde_json::{Value, json};
use std::path::Path;

const REBUILD_PROTOCOL: f64 = 1.0;
const FTS_BUILD_PROTOCOL: f64 = 1.0;
const REBUILD_COMMAND: &str = "gmax repair --rebuild";

/// Why the action stopped: Node's catch.
struct Stop(String);

impl From<String> for Stop {
    fn from(message: String) -> Self {
        Stop(message)
    }
}

pub fn run(inv: &Invocation) -> i32 {
    match repair(inv) {
        Ok(()) => 0,
        Err(Stop(message)) => {
            error(&format!("Failed to repair: {message}"));
            1
        }
    }
}

fn repair(inv: &Invocation) -> Result<(), Stop> {
    if flag(inv, "fts") {
        if flag(inv, "rebuild") {
            return Err(Stop("--fts cannot be combined with --rebuild".into()));
        }
        super::store_mutation_check()?;
        let capabilities = daemon_capabilities("--fts")?;
        if !protocol_is(capabilities.as_ref(), "ftsBuild", FTS_BUILD_PROTOCOL) {
            return Err(Stop("running daemon does not support the FTS build; restart the gmax daemon and retry".into()));
        }
        // The daemon finishes the build even if this client stops waiting.
        let done = ipc::send(&json!({"cmd": "fts-build"}), Some(30 * 60 * 1000));
        log(&fts_done_line(&done)?);
        return Ok(());
    }
    if flag(inv, "rebuild") {
        super::store_mutation_check()?;
        let capabilities = daemon_capabilities("--rebuild")?;
        if !protocol_is(capabilities.as_ref(), "exclusiveGenerationRebuild", REBUILD_PROTOCOL) {
            return Err(Stop(
                "running daemon does not support guarded rebuild protocol v1; restart the gmax daemon and retry".into(),
            ));
        }
        let cmd = json!({"cmd": "repair-v2", "protocol": 1});
        let done = ipc::send_streaming(&cmd, |p| log(&progress_line(p)), Some(24 * 60 * 60 * 1000))?;
        log(&rebuild_done_line(&done)?);
        if let Some(warning) = done.get("warning").and_then(Value::as_str) {
            warn(warning);
        }
        return Ok(());
    }
    schema_status()
}

/// The default action: the table's physical width against the configured
/// one, with the rebuild hint on a mismatch.
fn schema_status() -> Result<(), Stop> {
    let config = read_global_config();
    let config_dim = config.get("vectorDim").cloned();
    let lancedb = crate::cli::home::global_root().join("lancedb");
    let physical = schema_vector_dim(&lancedb)?;
    let projects = list_projects()
        .map_err(|e| registry_failure(e.to_string()))?
        .into_iter()
        .filter(|p| matches!(p.status.as_deref(), Some("indexed" | "pending")))
        .count();
    let config_text = js_str(config_dim.as_ref());
    let matches = |dim: i32| config_dim.as_ref().and_then(Value::as_f64) == Some(f64::from(dim));
    log(&match physical {
        None => "Vector table: none yet".to_string(),
        Some(dim) if matches(dim) => format!("Vector table: {dim}d (matches config)"),
        Some(dim) => format!("Vector table: {dim}d, config expects {config_text}d (MISMATCH)"),
    });
    match physical {
        Some(dim) if !matches(dim) => {
            log(&format!("\nRun {REBUILD_COMMAND} to rebuild {projects} project(s) at {config_text}d."))
        }
        _ => log("\nNo schema mismatch detected."),
    }
    Ok(())
}

/// `new VectorDB(lancedbDir).getSchemaVectorDim()`: `getDb`'s checks for a
/// store it would create, its shared lease and `mkdir`, then the `vector`
/// column's fixed width, `None` when there is no table or no such column.
fn schema_vector_dim(lancedb: &Path) -> Result<Option<i32>, Stop> {
    use crate::lease::{Options, StoreLease};
    let dir = lancedb.to_string_lossy().into_owned();
    let creating = !lancedb.exists();
    if creating {
        creation_allowed(lancedb)?;
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| e.to_string())?;
    let mut lease = StoreLease::acquire_shared(Options::new(&dir).role("gmax")).map_err(|e| Stop(e.to_string()))?;
    let result = (|| {
        if creating || !lancedb.exists() {
            creation_allowed(lancedb)?;
        }
        std::fs::create_dir_all(lancedb).map_err(|e| Stop(super::node_fs_error(&e, "mkdir", &dir, None)))?;
        rt.block_on(async {
            let db = lancedb::connect(&dir).execute().await?;
            let table = match db.open_table(crate::write::table::TABLE_NAME).execute().await {
                Ok(t) => t,
                Err(e) if crate::write::table::is_missing_table(&e) => return Ok(None),
                Err(e) => return Err(e),
            };
            let schema = table.schema().await?;
            Ok(schema.field_with_name("vector").ok().and_then(|f| match f.data_type() {
                arrow_schema::DataType::FixedSizeList(_, n) => Some(*n),
                _ => None,
            }))
        })
        .map_err(|e| Stop(binding_error(&e)))
    })();
    let _ = lease.release();
    result
}

/// `listProjects()`'s error.
fn registry_failure(message: String) -> Stop {
    Stop(message)
}

/// A LanceDB error as the Node binding's `convert_error` words it: the
/// error, then each cause appended as `Caused by: ...` with no line break
/// before it, indented 2 more spaces a level.
fn binding_error(e: &(dyn std::error::Error + 'static)) -> String {
    let mut message = e.to_string();
    let mut cause = e.source();
    let mut indent = 2;
    while let Some(err) = cause {
        let pad = " ".repeat(indent);
        let text = format!("Caused by: {err}");
        message.push_str(&text.lines().map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n"));
        cause = err.source();
        indent += 2;
    }
    message
}

/// `assertMutationAllowed()` and `assertFreshDiskMutationAllowed`, as
/// `getDb` runs them before it creates the store directory.
fn creation_allowed(lancedb: &Path) -> Result<(), String> {
    super::store_mutation_check()?;
    crate::meta::assert_fresh_disk_mutation_allowed(lancedb).map_err(|e| e.to_string())
}

/// `daemonCapabilities(flag)`: the daemon started or found, then its ping's
/// `capabilities`, `None` when the ping fails or carries none.
fn daemon_capabilities(flag: &str) -> Result<Option<Value>, String> {
    if !ipc::ensure_daemon_running()? {
        if daemon_bypassed() {
            return Err(format!(
                "{flag} needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it"
            ));
        }
        return Err(match autostart_disabled_undo() {
            Some(undo) => format!("daemon autostart is disabled and {flag} needs the daemon; re-enable with: {undo}"),
            None => "failed to start the gmax daemon".into(),
        });
    }
    let ping = ipc::send(&json!({"cmd": "ping"}), Some(10_000));
    if !truthy(ping.get("ok")) {
        return Ok(None);
    }
    Ok(ping.get("capabilities").filter(|c| c.is_object() || c.is_array()).cloned())
}

/// `capabilities?.<key> === protocol`.
fn protocol_is(capabilities: Option<&Value>, key: &str, protocol: f64) -> bool {
    capabilities.and_then(|c| c.get(key)).and_then(Value::as_f64) == Some(protocol)
}

/// `autostartDisabledUndo()`. The mutation check refuses every reason but
/// the gemma2 profile first; the rest are kept so the two stay one function.
pub(super) fn autostart_disabled_undo() -> Option<String> {
    Some(match ipc::autostart_disabled_reason()? {
        "profile" => "return to the original Small profile".into(),
        "safety" => "review the persistent host safety stop before resuming".into(),
        "env" => "unset GMAX_NO_AUTOSTART".into(),
        _ => format!("rm {}", crate::cli::home::global_root().join("autostart-disabled").display()),
    })
}

/// `String(v ?? fallback)`.
fn string_or(v: Option<&Value>, fallback: &str) -> String {
    match v {
        None | Some(Value::Null) => fallback.into(),
        Some(v) => js_string(v),
    }
}

/// The `fts-build` reply as Node prints it, or its error.
fn fts_done_line(done: &Value) -> Result<String, String> {
    if !truthy(done.get("ok")) {
        return Err(string_or(done.get("error"), "FTS build failed"));
    }
    if done.get("status").and_then(Value::as_str) == Some("exists") {
        return Ok("Full-text index already present; nothing built.".into());
    }
    let ms = match done.get("elapsedMs") {
        None | Some(Value::Null) => 0.0,
        v => js::number(v),
    };
    Ok(format!("Full-text index built in {}s.", to_fixed(ms / 1000.0, 1)))
}

/// One `repair-v2` progress message: `[phase] project n/total: message`.
fn progress_line(p: &Value) -> String {
    let phase = string_or(p.get("phase"), "rebuild");
    let project = p.get("project").and_then(Value::as_str).map(|s| format!(" {s}")).unwrap_or_default();
    let counts = match (p.get("processed"), p.get("total")) {
        (Some(a @ Value::Number(_)), Some(b @ Value::Number(_))) => format!(" {}/{}", js_string(a), js_string(b)),
        _ => String::new(),
    };
    let message = p.get("message").and_then(Value::as_str).map(|s| format!(": {s}")).unwrap_or_default();
    format!("[{phase}]{project}{counts}{message}")
}

/// The `repair-v2` done line, or the error with its blockers.
fn rebuild_done_line(done: &Value) -> Result<String, String> {
    if !truthy(done.get("ok")) {
        let blockers = match done.get("blockers") {
            Some(Value::Array(owners)) => {
                let mut named = Vec::with_capacity(owners.len());
                for owner in owners {
                    if owner.is_null() {
                        return Err("Cannot read properties of null (reading 'role')".into());
                    }
                    named.push(format!("{} pid={}", string_or(owner.get("role"), "unknown"), string_or(owner.get("pid"), "?")));
                }
                format!(" Blockers: {}.", named.join(", "))
            }
            _ => String::new(),
        };
        return Err(format!("{}.{blockers}", string_or(done.get("error"), "rebuild failed")));
    }
    Ok(format!(
        "Rebuild complete: {}/{} projects indexed.",
        string_or(done.get("completed"), "0"),
        string_or(done.get("total"), "0")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_prints_only_typed_parts() {
        assert_eq!(progress_line(&json!({"type": "progress"})), "[rebuild]");
        assert_eq!(progress_line(&json!({"phase": null, "project": 3})), "[rebuild]");
        assert_eq!(progress_line(&json!({"phase": 2, "processed": 1})), "[2]");
        assert_eq!(progress_line(&json!({"phase": "index", "processed": 1, "total": "2"})), "[index]");
        assert_eq!(
            progress_line(&json!({"phase": "index", "project": "repo", "processed": 1, "total": 4, "message": "ok"})),
            "[index] repo 1/4: ok"
        );
    }

    #[test]
    fn failed_rebuild_names_its_blockers() {
        assert_eq!(rebuild_done_line(&json!({"ok": false})), Err("rebuild failed.".into()));
        assert_eq!(
            rebuild_done_line(&json!({"ok": false, "error": "busy", "blockers": [{"role": "gmax", "pid": 7}, {}]})),
            Err("busy. Blockers: gmax pid=7, unknown pid=?.".into())
        );
        assert_eq!(
            rebuild_done_line(&json!({"ok": 0, "blockers": [null]})),
            Err("Cannot read properties of null (reading 'role')".into())
        );
        assert_eq!(rebuild_done_line(&json!({"ok": true, "completed": 2})), Ok("Rebuild complete: 2/0 projects indexed.".into()));
    }

    #[test]
    fn fts_done_reads_status_and_elapsed() {
        assert_eq!(fts_done_line(&json!({"ok": true, "status": "exists"})), Ok("Full-text index already present; nothing built.".into()));
        assert_eq!(fts_done_line(&json!({"ok": true, "elapsedMs": 1250})), Ok("Full-text index built in 1.3s.".into()));
        assert_eq!(fts_done_line(&json!({"ok": true})), Ok("Full-text index built in 0.0s.".into()));
        assert_eq!(fts_done_line(&json!({"ok": true, "elapsedMs": "x"})), Ok("Full-text index built in NaNs.".into()));
        assert_eq!(fts_done_line(&json!({"ok": false, "error": null})), Err("FTS build failed".into()));
    }

    #[test]
    fn capabilities_need_the_number() {
        assert!(protocol_is(Some(&json!({"ftsBuild": 1})), "ftsBuild", 1.0));
        assert!(!protocol_is(Some(&json!({"ftsBuild": "1"})), "ftsBuild", 1.0));
        assert!(!protocol_is(None, "ftsBuild", 1.0));
    }
}
