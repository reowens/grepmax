//! `project-root.ts`, `project-registry.ts`'s root resolution and
//! `cli-error-guidance.ts`, plus `withLocalStore`: what every command uses to
//! find its project and read the store without the daemon.

use super::home::{cwd, global_root};
use super::out;
use super::store_access::Failure;
use crate::generation::registry::{ProjectEntry, load_raw, load_registry};
use crate::lease::{Options, StoreLease};
use crate::walk::node_path;
use serde_json::Value;
use std::path::Path;

/// `listProjects()`.
pub fn list_projects() -> anyhow::Result<Vec<ProjectEntry>> {
    load_registry(&global_root())
}

/// `listProjects()` with each entry's JSON object (`lastIndexed` and the
/// fields `ProjectEntry` does not keep).
pub fn list_raw() -> anyhow::Result<Vec<serde_json::Map<String, Value>>> {
    load_raw(&global_root())
}

/// `findGitRoot`.
pub fn find_git_root(start: &str) -> Option<String> {
    let mut dir = node_path::resolve(start);
    loop {
        if Path::new(&node_path::join(&dir, ".git")).exists() {
            return Some(dir);
        }
        let parent = node_path::dirname(&dir);
        if parent == dir {
            return None;
        }
        dir = parent;
    }
}

/// `findProjectRoot(startDir)`.
pub fn find_project_root(start: &str) -> String {
    let start = crate::paths::resolve(&cwd(), start);
    let git = find_git_root(&start);
    let roots: Vec<String> = list_projects().unwrap_or_default().iter().map(|p| node_path::resolve(&p.root)).collect();
    if let Some(g) = &git
        && roots.contains(g)
    {
        return g.clone();
    }
    let mut ancestors: Vec<&String> = roots.iter().filter(|r| node_path::is_path_within(r, &start)).collect();
    ancestors.sort_by_key(|r| std::cmp::Reverse(r.encode_utf16().count()));
    if let Some(a) = ancestors.first() {
        return (*a).clone();
    }
    git.unwrap_or(start)
}

pub struct ProjectPaths {
    pub root: String,
    pub data_dir: String,
    pub lancedb_dir: String,
    pub cache_dir: String,
}

/// `ensureProjectPaths(startDir)`.
pub fn ensure_project_paths(start: &str) -> ProjectPaths {
    let root = find_project_root(start);
    let global = global_root();
    let lancedb = global.join("lancedb");
    let cache = global.join("cache");
    if crate::storage::ordinary(&lancedb).is_ok() && crate::storage::ordinary(&cache).is_ok() {
        let _ = std::fs::create_dir_all(&lancedb);
        let _ = std::fs::create_dir_all(&cache);
    }
    ProjectPaths {
        root,
        data_dir: global.to_string_lossy().into_owned(),
        lancedb_dir: lancedb.to_string_lossy().into_owned(),
        cache_dir: cache.to_string_lossy().into_owned(),
    }
}

/// `resolveProjectRoot(arg)`.
pub fn resolve_project_root(arg: &str) -> anyhow::Result<String> {
    let resolved = crate::paths::resolve(&cwd(), arg);
    if arg.contains('/') || arg.contains('\\') || Path::new(&resolved).exists() {
        return Ok(resolved);
    }
    let all = list_projects()?;
    let matches: Vec<&ProjectEntry> = all.iter().filter(|p| p.name == arg).collect();
    match matches.len() {
        1 => Ok(matches[0].root.clone()),
        0 => {
            let list = if all.is_empty() {
                "  (none registered)".to_string()
            } else {
                all.iter().map(|p| format!("  {} {}", pad_end(&p.name, 24), p.root)).collect::<Vec<_>>().join("\n")
            };
            anyhow::bail!("No registered project named \"{arg}\".\nAvailable:\n{list}")
        }
        _ => {
            let paths = matches.iter().map(|p| format!("  {}", p.root)).collect::<Vec<_>>().join("\n");
            anyhow::bail!("Multiple registered projects named \"{arg}\":\n{paths}\nPass an absolute path to disambiguate.")
        }
    }
}

/// `resolveRootOrExit(arg)`: `None` once the error is printed (exit 1).
pub fn resolve_root_or_exit(arg: Option<&str>) -> Option<String> {
    let root = match arg.filter(|a| !a.is_empty()) {
        None => Some(cwd()),
        Some(a) => match resolve_project_root(a) {
            Ok(r) => Some(r),
            Err(e) => {
                out::error(&e.to_string());
                None
            }
        },
    }?;
    if crate::walk::private::blocked(&root) {
        out::error(crate::walk::private::READ_REFUSAL);
        return None;
    }
    Some(root)
}

/// `s.padEnd(n)` in UTF-16 units.
pub fn pad_end(s: &str, n: usize) -> String {
    let w = s.encode_utf16().count();
    if w >= n { s.to_string() } else { format!("{s}{}", " ".repeat(n - w)) }
}

/// `s.padStart(n)` in UTF-16 units.
pub fn pad_start(s: &str, n: usize) -> String {
    let w = s.encode_utf16().count();
    if w >= n { s.to_string() } else { format!("{}{s}", " ".repeat(n - w)) }
}

/// `formatCliErrorGuidance(message)`.
pub fn format_cli_error_guidance(message: &str) -> String {
    let reason = strip_daemon_prefix(message);
    if reason == "DAEMON_BUSY" || reason == "daemon busy" || reason.starts_with("daemon busy: exclusive operation ") {
        return format!("{message}\nNext: Check gmax status, wait for the exclusive operation to finish, then retry.");
    }
    if reason == "daemon initializing" || reason == "daemon not ready" {
        return format!("{message}\nNext: Wait for daemon startup to finish, check gmax status, then retry.");
    }
    if reason == "DAEMON_CLOSING" || reason == "daemon is closing" {
        return format!("{message}\nNext: Wait for daemon shutdown to finish, check gmax status, then retry.");
    }
    if reason.starts_with("unknown command") {
        if message.contains("gmax watch restart") {
            return message.to_string();
        }
        return format!(
            "{message}\nNext: The live daemon does not support this command; run gmax watch restart to use the installed CLI version."
        );
    }
    message.to_string()
}

/// `/^Daemon [a-z][a-z .-]* failed: /i` removed.
fn strip_daemon_prefix(message: &str) -> &str {
    let lower = message.to_ascii_lowercase();
    if !lower.starts_with("daemon ") {
        return message;
    }
    let rest = &lower[7..];
    let Some(first) = rest.chars().next() else { return message };
    if !first.is_ascii_lowercase() {
        return message;
    }
    let mut end = 0;
    for (i, c) in rest.char_indices() {
        if c.is_ascii_lowercase() || matches!(c, ' ' | '.' | '-') {
            end = i + 1;
        } else {
            break;
        }
    }
    // Backtrack to the last " failed: " the greedy class can reach.
    let span = &rest[..end];
    let tail_ok = |k: usize| rest[k..].starts_with(" failed: ");
    let mut k = span.len();
    while k >= 1 {
        if tail_ok(k) {
            return &message[7 + k + " failed: ".len()..];
        }
        k -= 1;
    }
    message
}

/// Node's LanceDB starts `env_logger` from `LANCEDB_LOG`, warn by default, so
/// what Lance warns about in-process reaches stderr in its default format.
struct LanceLog;

impl log::Log for LanceLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let ts = chrono::DateTime::from_timestamp(secs, 0).map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default();
        crate::cli::out::stderr(&format!("[{ts} {:<5} {}] {}\n", r.level(), r.module_path().unwrap_or(r.target()), r.args()));
    }

    fn flush(&self) {}
}

pub(crate) fn install_lance_log() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // Lance's documentation links name the binding, as Node's does.
        lancedb::docs::set_sdk_ident("nodejs", "0.42.1");
        if log::set_logger(&LanceLog).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
    });
}

/// `withLocalStore(lancedbDir, fn)`: a shared lease and the store opened
/// in-process, released after `f`.
pub fn with_local_store<T>(lancedb_dir: &str, f: impl AsyncFnOnce(&crate::store::Store) -> anyhow::Result<T>) -> Result<T, Failure> {
    install_lance_log();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(anyhow::Error::from)?;
    let mut lease = StoreLease::acquire_shared(Options::new(lancedb_dir).role("gmax"))?;
    let result = rt.block_on(async {
        // `VectorDB.getDb`'s `native-store` reservation, held while it is open.
        let _held = crate::cli::admin::budget::hold(crate::store::cache_mb() as f64, "native-store")?;
        let store = crate::store::Store::open(lancedb_dir).await?;
        f(&store).await
    });
    let _ = lease.release();
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_prefixes_strip_as_the_regex_does() {
        assert_eq!(strip_daemon_prefix("Daemon project failed: daemon busy"), "daemon busy");
        assert_eq!(strip_daemon_prefix("Daemon rows.project failed: x"), "x");
        assert_eq!(strip_daemon_prefix("daemon busy"), "daemon busy");
    }
}
