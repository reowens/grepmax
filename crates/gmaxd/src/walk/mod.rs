//! R6-2a: finding files and watching them. `walk` is the indexer's walk
//! (`walker.ts`, `file-policy.ts`, `ignore-patterns.ts`, the `ignore`
//! package); `watch` is the watcher (`watcher*.ts`) and the queue in front of
//! the batch processor.

pub mod config;
pub mod content;
pub mod gitignore;
pub mod node_path;
pub mod patterns;
pub mod policy;
pub mod private;
pub mod walker;
pub mod watch;

use anyhow::{Result, anyhow};
use std::io::Write;

/// `gmaxd walk --root <dir>`: the indexed file list, one path relative to the
/// root per line, in walk order, as the syncer's walk yields it (with the
/// syncer's extra `**/.git/**` and `**/.gmax/**` patterns). Errors and an
/// incomplete root go to stderr.
pub fn cli_walk(args: &[(String, String)]) -> Result<()> {
    let root = args.iter().find(|(k, _)| k == "root").map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--root is required"))?;
    let root = crate::paths::resolve(&std::env::current_dir()?.to_string_lossy(), &root);
    let policy = policy::ProjectFilePolicy::with_options(&root, &["**/.git/**", "**/.gmax/**"], None);
    let mut state = walker::WalkState::default();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let mut count = 0usize;
    walker::walk(&root, &policy, &mut state, &mut |rel| {
        count += 1;
        writeln!(out, "{rel}").is_ok()
    });
    out.flush()?;
    eprintln!("files={count} rootComplete={} errors={}", state.root_complete, state.errors.len());
    for (path, error) in &state.errors {
        eprintln!("error {path}: {error}");
    }
    Ok(())
}
