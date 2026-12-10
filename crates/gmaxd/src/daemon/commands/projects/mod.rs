//! The project commands of `ipc-handler.ts`: `add` (`Daemon.addProject`),
//! `ensure-project` (`ensureProject`), `remove` (`removeProject`), `watch`
//! (`requestWatch`), `unwatch` (`releaseWatch`) and `project-stats`
//! (`projectStats`), on the shared [`crate::daemon::projects::Projects`]
//! and the operation coordinator in `indexing::ops`.

pub mod startup;

use crate::daemon::{Cmd, Reply};
use futures::future::BoxFuture;

pub fn handle<'a>(_server: &'a crate::Server, name: &'a str, _cmd: &'a Cmd) -> BoxFuture<'a, Option<Reply>> {
    Box::pin(async move {
        match name {
            _ => None,
        }
    })
}
