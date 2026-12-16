//! `src/commands/decline.ts`: `recordDeclined` from the hooks'
//! `repo-status.js`, with Node's error text when it throws.

use super::{node_fs_error, opt_arg};
use crate::cli::home::cwd;
use crate::cli::out::{error, log};
use crate::cli::parse::Invocation;
use crate::cli::repo_status::{canonical, read_declined, repo_root_for, selected_home};
use crate::walk::node_path;
use serde_json::json;

pub fn run(inv: &Invocation) -> i32 {
    let dir = opt_arg(inv, 0).map(|d| crate::paths::resolve(&cwd(), d)).unwrap_or_else(cwd);
    match record_declined(&dir) {
        Ok(root) => {
            log(&format!("gmax will not offer to index {root}. Run `gmax add` there to index it later."));
            0
        }
        Err(message) => {
            error(&format!("gmax: could not record the choice: {message}"));
            1
        }
    }
}

/// `writeDeclined(home, roots)`, with Node's error text.
fn write_declined(home: &str, roots: &[String]) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| node_fs_error(&e, "mkdir", home, None))?;
    let file = node_path::join(home, "declined.json");
    let tmp = format!("{file}.{}.tmp", std::process::id());
    let body = super::jsobj::js_pretty(&json!({ "roots": roots }));
    std::fs::write(&tmp, format!("{body}\n")).map_err(|e| node_fs_error(&e, "open", &tmp, None))?;
    std::fs::rename(&tmp, &file).map_err(|e| node_fs_error(&e, "rename", &tmp, Some(&file)))
}

/// `recordDeclined(dir)`: the repo root, added to `declined.json` once.
fn record_declined(dir: &str) -> Result<String, String> {
    let root = repo_root_for(&canonical(dir));
    let home = selected_home(&root)?;
    crate::storage::ordinary(&home).map_err(|e| e.to_string())?;
    let mut roots = read_declined(&home);
    if !roots.contains(&root) {
        roots.push(root.clone());
        write_declined(&home, &roots)?;
    }
    Ok(root)
}
