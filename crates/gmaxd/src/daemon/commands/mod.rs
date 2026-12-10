//! The command groups, asked in this order. Add a group's `pub mod` line and
//! its `handle` line; `verbs` stays last.

pub mod documents;
pub mod indexing;
pub mod llm;
pub mod projects;
pub mod search;
pub mod service;
pub mod verbs;

use super::Handler;

pub const GROUPS: &[Handler] = &[
    service::handle,
    search::handle,
    documents::handle,
    indexing::handle,
    llm::handle,
    projects::handle,
    verbs::handle,
];
