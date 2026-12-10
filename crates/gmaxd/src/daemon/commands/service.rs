//! `ping` and `shutdown`. The connection loop stops the server after it
//! writes the `shutdown` answer.

use crate::daemon::{Cmd, Reply};
use crate::generation::project::{ProjectGeneration, rebuild_pending};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

/// `DAEMON_VERSION`: gmax's package version, which the CLI compares with its
/// own to decide whether the daemon needs a restart (`commands/watch.ts`).
static DAEMON_VERSION: LazyLock<String> = LazyLock::new(|| {
    serde_json::from_str::<Value>(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../package.json")))
        .ok()
        .and_then(|v| v.get("version").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
});

/// `EXCLUSIVE_GENERATION_REBUILD_PROTOCOL`.
const EXCLUSIVE_GENERATION_REBUILD_PROTOCOL: u32 = 1;
/// `READ_VERBS_PROTOCOL`.
const READ_VERBS_PROTOCOL: u32 = 1;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, _cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        match name {
            "ping" => Some(Reply::Line(ping(server))),
            "shutdown" => Some(Reply::Line(json!({"ok": true}))),
            _ => None,
        }
    })
}

/// The `ping` answer. The store is open before the socket listens, so the
/// daemon is ready and its resources are generation 1 from the first ping.
/// The operation status is the coordinator's (`open`, `exclusive-pending`
/// or `exclusive`; gmaxd has no closing state, as the connection loop stops
/// accepting once `shutdown` arrives); the service is `serviceStatus()`,
/// paused or active.
fn ping(server: &crate::Server) -> Value {
    let generation = ProjectGeneration::embedder(crate::generation::default_home());
    let mut m = Map::new();
    m.insert("ok".into(), json!(true));
    m.insert("ready".into(), json!(true));
    m.insert("pid".into(), json!(std::process::id()));
    m.insert("uptime".into(), json!(server.started.elapsed().as_secs()));
    m.insert("version".into(), json!(crate::daemon::control::version().unwrap_or(&DAEMON_VERSION)));
    m.insert("operationStatus".into(), json!(crate::daemon::commands::indexing::ops::status()));
    m.insert("service".into(), crate::daemon::commands::projects::service::service_status());
    // A pause drops the resources (`this.resources = null`).
    let paused = crate::daemon::commands::indexing::ops::paused_reason().is_some();
    m.insert("resourceGeneration".into(), if paused { Value::Null } else { json!(1) });
    m.insert("rebuildPending".into(), json!(rebuild_pending(&generation.home)));
    let migrations = crate::daemon::migration::status(&generation.home);
    if !migrations.is_empty() {
        m.insert("embeddingMigrations".into(), Value::Array(migrations));
    }
    m.insert(
        "capabilities".into(),
        json!({
            "exclusiveGenerationRebuild": EXCLUSIVE_GENERATION_REBUILD_PROTOCOL,
            "readVerbs": READ_VERBS_PROTOCOL,
            "searchDiagnostics": 1,
            "existingIndexOnlySearch": 1,
            "perFileSearch": 1,
            "ftsBuild": 1,
            "watchLeases": 1,
            "watchPins": 1,
        }),
    );
    Value::Object(m)
}
