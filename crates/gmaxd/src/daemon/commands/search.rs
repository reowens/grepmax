//! `search` and `search-v2` (`handleDaemonSearch`), answered by
//! `crate::handle_search`.

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;
use serde_json::json;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        if name != "search" && name != "search-v2" {
            return None;
        }
        let answer = match crate::handle_search(server, cmd, name == "search-v2").await {
            Ok(v) => v,
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        Some(Reply::Line(answer))
    })
}
