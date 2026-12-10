//! The registered read verbs (`getReadVerb` in Node's `default:` branch),
//! each run as a shared operation with the paused-read rules
//! (`service::paused_read`). Last in `GROUPS`: a name no verb has falls
//! through to `unknown command`.

use crate::daemon::commands::projects::service::paused_read;
use crate::daemon::{Cmd, Reply};
use crate::verbs;
use futures::future::BoxFuture;
use serde_json::Value;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        let name = verbs::VERB_NAMES.iter().copied().find(|n| *n == name)?;
        let answer = paused_read(name, cmd, |cmd| async move {
            let store = server.store();
            let ctx = verbs::Ctx { store: &store, home: Some(&server.home) };
            verbs::dispatch(&ctx, name, &cmd).await.unwrap_or(Value::Null)
        })
        .await;
        Some(Reply::Line(answer))
    })
}
