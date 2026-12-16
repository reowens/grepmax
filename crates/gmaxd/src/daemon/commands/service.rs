//! `ping` and `shutdown`. The connection loop stops the server after it
//! writes the `shutdown` answer.

use crate::daemon::{Cmd, Reply};
use crate::generation::project::{ProjectGeneration, rebuild_pending};
use futures::future::BoxFuture;
use serde_json::{Map, Value, json};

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
    m.insert("version".into(), json!(crate::daemon::control::version().unwrap_or(env!("CARGO_PKG_VERSION"))));
    if let Some(payload) = crate::assets::current() {
        use sha2::{Digest, Sha256};
        m.insert("assetsSha256".into(), json!(payload.inventory_sha256));
        m.insert("payloadRoot".into(), json!(payload.root));
        let standalone = std::env::var("GMAX_BACKGROUND").as_deref() == Ok("true")
            && ["INVOCATION_ID", "LAUNCH_JOBKEY_LABEL", "NOTIFY_SOCKET"].iter().all(|key| std::env::var_os(key).is_none());
        m.insert("standaloneBackground".into(), json!(standalone));
        if let Some(token) = crate::HANDOVER.get() {
            let id: String = Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            m.insert("handoverId".into(), json!(id));
        }
    }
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
