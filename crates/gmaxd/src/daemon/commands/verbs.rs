//! The registered read verbs (`getReadVerb` in Node's `default:` branch).
//! Last in `GROUPS`: a name no verb has falls through to `unknown command`.

use crate::daemon::{Cmd, Reply};
use crate::verbs;
use futures::future::BoxFuture;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        let store = server.store();
        let ctx = verbs::Ctx { store: &store, roots: &server.roots };
        verbs::dispatch(&ctx, name, cmd).await.map(Reply::Line)
    })
}
