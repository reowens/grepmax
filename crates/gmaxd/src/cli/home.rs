//! `bin.ts`'s `selectHome`: a command aimed at a project under a secondary
//! store's prefix runs against that store, in-process, and the working
//! directory reads in the registered form of its project.

use crate::daemon::commands::documents::contract::{candidates, within};
use crate::walk::node_path;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static CWD: OnceLock<String> = OnceLock::new();

/// `process.cwd()`, after `alignCwdWithRegistry` may have replaced it.
pub fn cwd() -> String {
    CWD.get_or_init(physical_cwd).clone()
}

fn physical_cwd() -> String {
    std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into())
}

fn user_home() -> PathBuf {
    PathBuf::from(crate::sys::host::home_dir())
}

/// `PATHS.globalRoot`, read after `select` has run.
pub fn global_root() -> PathBuf {
    crate::generation::default_home()
}

/// `PATHS.sharedRoot`.
pub fn shared_root() -> PathBuf {
    user_home().join(".gmax")
}

fn option_value(argv: &[String], names: &[&str]) -> Option<String> {
    for (i, a) in argv.iter().enumerate() {
        for n in names {
            if a == n
                && let Some(v) = argv.get(i + 1).filter(|v| !v.is_empty())
            {
                return Some(v.clone());
            }
            if let Some(v) = a.strip_prefix(&format!("{n}=")) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// `commandTarget`.
fn command_target(argv: &[String], cwd: &str) -> String {
    let explicit = option_value(argv, &["--root", "--store"])
        .or_else(|| if argv.first().map(String::as_str) == Some("index") { option_value(argv, &["--path", "-p"]) } else { None })
        .or_else(|| std::env::var("GMAX_STORE").ok().filter(|v| !v.is_empty()));
    if let Some(e) = explicit {
        return crate::paths::resolve(cwd, &e);
    }
    if matches!(argv.first().map(String::as_str), Some("add" | "remove"))
        && let Some(p) = argv[1..].iter().find(|a| !a.starts_with('-'))
        && (p.contains(node_path::sep()) || Path::new(&crate::paths::resolve(cwd, p)).exists())
    {
        return crate::paths::resolve(cwd, p);
    }
    cwd.to_string()
}

use crate::storage::Route as Store;

pub fn read_stores() -> anyhow::Result<Vec<Store>> {
    crate::storage::routes(&shared_root().join("stores.json"))
}

pub fn volume_of(p: &str) -> Option<String> {
    let r = node_path::resolve(p);
    let parts: Vec<&str> = r.split('/').collect();
    (parts.get(1) == Some(&"Volumes") && parts.get(2).is_some_and(|s| !s.is_empty())).then(|| format!("/Volumes/{}", parts[2]))
}

pub enum Match {
    Primary,
    Store(Store),
    Offline(Store, String),
}

/// `matchStore`.
pub fn match_store(target: &str) -> anyhow::Result<Match> {
    let mut stores = read_stores()?;
    if stores.is_empty() {
        return Ok(Match::Primary);
    }
    stores.sort_by_key(|s| std::cmp::Reverse(node_path::resolve(&s.prefix).encode_utf16().count()));
    for cand in candidates(target) {
        if let Some(i) = stores.iter().position(|s| within(&cand, &node_path::resolve(&s.prefix))) {
            let store = stores.swap_remove(i);
            crate::storage::ordinary(&store.home)?;
            let volume = volume_of(&store.home).or_else(|| volume_of(&store.prefix));
            if let Some(v) = volume
                && !Path::new(&v).exists()
            {
                return Ok(Match::Offline(store, v));
            }
            return Ok(Match::Store(store));
        }
    }
    Ok(Match::Primary)
}

/// `selectHome()`. `Err` is the exit code after the offline-drive refusal.
pub fn select(argv: &[String]) -> Result<(), i32> {
    let refuse = |e: anyhow::Error| {
        super::out::stderr(&format!("gmax: {e}\n"));
        2
    };
    crate::storage::ordinary(global_root()).map_err(refuse)?;
    if let Some(store) = option_value(argv, &["--store"]).or_else(|| std::env::var("GMAX_STORE").ok().filter(|v| !v.is_empty())) {
        crate::storage::ordinary(store).map_err(refuse)?;
    }
    if std::env::var_os("GMAX_HOME").is_some_and(|v| !v.is_empty()) {
        return Ok(());
    }
    let first = argv.first().map(String::as_str);
    let explicit = super::explicit_command(argv);
    if matches!(first, Some("mcp" | "status")) || matches!(explicit.as_deref(), Some("recover" | "fts-refresh" | "compact")) {
        return Ok(());
    }
    match match_store(&command_target(argv, &physical_cwd())).map_err(refuse)? {
        Match::Primary => Ok(()),
        Match::Offline(store, volume) => {
            super::out::stderr(&format!(
                "gmax: this project's index lives on {volume}, which is not mounted (store {}). Connect the drive and run the command again.\n",
                store.home
            ));
            Err(2)
        }
        Match::Store(store) => {
            // SAFETY: the client is single-threaded until a command starts its runtime.
            unsafe {
                std::env::set_var("GMAX_HOME", &store.home);
                std::env::set_var("GMAX_NO_AUTOSTART", "1");
                std::env::set_var("GMAX_SECONDARY_STORE", "1");
            }
            seed_config(&store.home);
            align_cwd(&store.home);
            Ok(())
        }
    }
}

fn seed_config(home: &str) {
    let target = Path::new(home).join("config.json");
    if target.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(home);
    let _ = std::fs::copy(shared_root().join("config.json"), target);
}

fn realpath_or(p: &str) -> String {
    node_path::realpath(p).unwrap_or_else(|_| node_path::resolve(p))
}

/// `registeredForm`.
fn registered_form(cwd: &str, roots: &[String]) -> Option<String> {
    for root in roots {
        let rel = node_path::relative(&realpath_or(root), cwd);
        if rel.is_empty() {
            return Some(root.clone());
        }
        if !rel.starts_with("..") && !node_path::is_absolute(&rel) {
            return Some(node_path::join(root, &rel));
        }
    }
    None
}

fn align_cwd(home: &str) {
    let Ok(raw) = std::fs::read_to_string(Path::new(home).join("projects.json")) else { return };
    let Ok(Value::Array(projects)) = serde_json::from_str::<Value>(&raw) else { return };
    let roots: Vec<String> = projects.iter().filter_map(|p| p.get("root")?.as_str().map(str::to_string)).collect();
    let physical = physical_cwd();
    if let Some(logical) = registered_form(&physical, &roots)
        && logical != physical
    {
        let _ = CWD.set(logical);
    }
}

/// `findLegacyProjectIndex(process.cwd(), PATHS.globalRoot)`.
pub fn legacy_project_index() -> Option<String> {
    let dir = node_path::join(&cwd(), ".gmax");
    if !Path::new(&dir).join("lancedb").exists() {
        return None;
    }
    let global = global_root().to_string_lossy().into_owned();
    (realpath_or(&dir) != realpath_or(&global)).then_some(dir)
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn registered_form_on_windows() {
        crate::paths::as_windows(|| {
            let roots = vec![r"C:\w\repo".to_string()];
            assert_eq!(registered_form(r"C:\w\repo\src", &roots).as_deref(), Some(r"C:\w\repo\src"));
            assert_eq!(registered_form(r"D:\w\repo\src", &roots), None);
        });
    }

    #[test]
    fn add_target_on_windows() {
        crate::paths::as_windows(|| {
            let argv = vec!["add".to_string(), r"sub\dir".to_string()];
            assert_eq!(command_target(&argv, r"C:\p"), r"C:\p\sub\dir");
        });
    }
}
