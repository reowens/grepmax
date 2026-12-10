//! The indexing and repair commands of `ipc-handler.ts`: `index`
//! (`Daemon.indexProject`), `fts-build` (`buildMissingFTSIndex`), `optimize`
//! (`runOptimize`), `repair` (always refused) and `repair-v2`
//! (`repairRebuild`).
//!
//! [`ops`] stands in for Node's operation coordinator. gmaxd has no host
//! pressure probe and no paused mode, so the refusals that come from them
//! never appear here.

pub mod fts;
pub mod ops;

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::{Value, json};

/// `EXCLUSIVE_GENERATION_REBUILD_PROTOCOL`.
pub const EXCLUSIVE_GENERATION_REBUILD_PROTOCOL: f64 = 1.0;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        match name {
            "repair" => Some(Reply::Line(json!({
                "ok": false,
                "error": "legacy repair protocol is disabled; restart gmax and use repair-v2",
                "code": "REBUILD_PROTOCOL_REQUIRED",
            }))),
            "repair-v2" => {
                // `cmd.protocol !== 1`.
                let protocol = cmd.get("protocol").and_then(Value::as_f64);
                if protocol != Some(EXCLUSIVE_GENERATION_REBUILD_PROTOCOL) {
                    return Some(Reply::Line(json!({
                        "ok": false,
                        "error": "unsupported exclusive rebuild protocol",
                        "code": "REBUILD_PROTOCOL_REQUIRED",
                    })));
                }
                None
            }
            "index" => {
                let root = crate::js_string(cmd.get("root"));
                if root.is_empty() {
                    return Some(Reply::Line(json!({"ok": false, "error": "missing root"})));
                }
                server.projects.lease_for_cli(&root);
                None
            }
            "fts-build" => Some(Reply::Line(fts::fts_build(server).await)),
            _ => None,
        }
    })
}
