//! The commands R6-3a5a answers: `add`, `ensure-project`, `remove`,
//! `watch`, `unwatch` and `project-stats`.

use super::{add, remove, watch};
use crate::daemon::commands::indexing::Ctx;
use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::{Value, json};

/// `String(cmd.root || "")`, or the `missing root` answer.
fn root_of(cmd: &Cmd) -> Result<String, Reply> {
    let root = crate::js_string(cmd.get("root"));
    if root.is_empty() {
        return Err(Reply::Line(json!({"ok": false, "error": "missing root"})));
    }
    Ok(root)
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

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        if !matches!(name, "add" | "ensure-project" | "remove" | "watch" | "unwatch" | "project-stats") {
            return None;
        }
        let root = match root_of(cmd) {
            Ok(r) => r,
            Err(reply) => return Some(reply),
        };
        let ctx = Ctx::of(server);
        Some(match name {
            "add" | "ensure-project" => {
                let kind = if name == "add" { add::Kind::Add } else { add::Kind::Ensure };
                server.projects.lease_for_cli(&root);
                stream(move |tx| add::run(ctx, root, kind, tx))
            }
            "remove" => stream(move |tx| remove::run(ctx, root, tx)),
            "watch" => watch::watch(&ctx, root, cmd).await,
            "unwatch" => watch::unwatch(&ctx, root, cmd).await,
            _ => watch::project_stats(&ctx, &root).await,
        })
    })
}
