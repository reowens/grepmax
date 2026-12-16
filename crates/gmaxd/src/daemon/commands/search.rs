//! `search` and `search-v2` (`handleDaemonSearch`), answered by
//! `crate::handle_search` as a shared operation. A paused daemon admits it
//! as Node's `keyword-search` paused read, and `handle_search` answers it
//! from the full-text index alone (`crate::daemon::paused::search`).

use crate::daemon::commands::indexing::ops;
use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::json;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        if name != "search" && name != "search-v2" {
            return None;
        }
        if cmd.get("projectRoot").and_then(serde_json::Value::as_str)
            .is_some_and(|root| !root.is_empty() && crate::walk::private::blocked(root)) {
            return Some(Reply::Line(json!({"ok": false, "error": crate::walk::private::READ_REFUSAL})));
        }
        // `Daemon.search`'s pressure check: a new quarantine pauses an active
        // daemon first, so the search runs as the paused keyword search.
        if let Some(stopping) = crate::daemon::pressure::search_precheck() {
            return Some(Reply::Line(stopping));
        }
        let operation = if ops::paused_reason().is_some() { "keyword-search" } else { "search" };
        let _op = match ops::admit(operation).await {
            Ok(op) => op,
            Err(refusal) => return Some(Reply::Line(refusal.response())),
        };
        let answer = match crate::handle_search(server, cmd, name == "search-v2").await {
            Ok(v) => v,
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        Some(Reply::Line(answer))
    })
}
