//! The indexing and repair commands of `ipc-handler.ts`: `index`
//! (`Daemon.indexProject`), `fts-build` (`buildMissingFTSIndex`), `optimize`
//! (`runOptimize`), `repair` (always refused) and `repair-v2`
//! (`repairRebuild`).
//!
//! [`ops`] stands in for Node's operation coordinator. gmaxd has no host
//! pressure probe and no paused mode, so the refusals that come from them
//! never appear here.

pub mod fts;
pub mod index;
pub mod ops;
pub mod optimize;
pub mod repair;

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

/// The parts of the server a streaming command keeps after its request.
#[derive(Clone)]
pub struct Ctx {
    pub projects: Arc<crate::daemon::projects::Projects>,
    pub slot: Arc<crate::daemon::store_slot::StoreSlot>,
    pub home: PathBuf,
    pub generation: crate::generation::Generation,
}

impl Ctx {
    pub fn of(server: &crate::Server) -> Self {
        Ctx {
            projects: server.projects.clone(),
            slot: server.store.clone(),
            home: server.home.clone(),
            generation: server.generation.clone(),
        }
    }
}

/// Runs a streaming command on its own task and answers with its stream.
fn stream<F, Fut>(run: F) -> Reply
where
    F: FnOnce(tokio::sync::mpsc::UnboundedSender<Value>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(run(tx));
    Reply::Stream(rx)
}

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
                let ctx = Ctx::of(server);
                Some(stream(move |tx| repair::repair_rebuild(ctx, tx)))
            }
            "index" => {
                let root = crate::js_string(cmd.get("root"));
                if root.is_empty() {
                    return Some(Reply::Line(json!({"ok": false, "error": "missing root"})));
                }
                server.projects.lease_for_cli(&root);
                let (reset, dry_run) = (crate::verbs::truthy(cmd.get("reset")), crate::verbs::truthy(cmd.get("dryRun")));
                let ctx = Ctx::of(server);
                Some(stream(move |tx| index::index_project(ctx, root, reset, dry_run, tx)))
            }
            "fts-build" => Some(Reply::Line(fts::fts_build(server).await)),
            "optimize" => Some(Reply::Line(optimize::optimize(Ctx::of(server)).await)),
            _ => None,
        }
    })
}
