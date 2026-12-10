//! The project commands of `ipc-handler.ts`: `add` (`Daemon.addProject`),
//! `ensure-project` (`ensureProject`), `remove` (`removeProject`), `watch`
//! (`requestWatch`), `unwatch` (`releaseWatch`) and `project-stats`
//! (`projectStats`), on the shared [`crate::daemon::projects::Projects`]
//! and the operation coordinator in `indexing::ops`.

pub mod add;
pub mod host;
pub mod remove;
pub mod routes;
pub mod service;
pub mod startup;
pub mod watch;

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;

pub fn handle<'a>(server: &'a crate::Server, name: &'a str, cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        match name {
            "status" => Some(Reply::Line(service::status(server))),
            "pause" => Some(Reply::Line(service::pause(server, cmd))),
            _ => routes::handle(server, name, cmd).await,
        }
    })
}
