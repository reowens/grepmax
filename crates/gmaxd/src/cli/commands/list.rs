//! `src/commands/list.ts`.

use super::style::{bold, dim, green, red, yellow};
use super::{ago, date_parse, embed_mode, flag, legacy_notice, shorten_path, uncaught};
use crate::cli::home::{cwd, global_root};
use crate::cli::out::{js_number, log, to_fixed};
use crate::cli::parse::Invocation;
use crate::cli::project::{ensure_project_paths, find_project_root, list_projects, list_raw, pad_end};
use crate::generation::config::read_global_config;
use crate::generation::{State, project_embedding_status};
use std::path::Path;

pub fn run(inv: &Invocation) -> i32 {
    let result = if flag(inv, "all") { show_all() } else { show_current() };
    match result {
        Ok(()) => 0,
        Err(e) => uncaught(e),
    }
}

/// `formatSize`.
fn format_size(bytes: f64) -> String {
    const K: f64 = 1024.0;
    if bytes < K {
        format!("{} B", js_number(bytes))
    } else if bytes < K * K {
        format!("{} KB", to_fixed(bytes / K, 1))
    } else if bytes < K * K * K {
        format!("{} MB", to_fixed(bytes / (K * K), 1))
    } else {
        format!("{} GB", to_fixed(bytes / (K * K * K), 1))
    }
}

/// `getDirectorySize`: `statSync` follows links; the first error ends that
/// folder's sum.
fn directory_size(dir: &Path) -> f64 {
    let mut total = 0.0;
    let Ok(items) = std::fs::read_dir(dir) else { return 0.0 };
    for item in items {
        let Ok(item) = item else { return total };
        let path = item.path();
        let Ok(md) = std::fs::metadata(&path) else { return total };
        total += if md.is_dir() { directory_size(&path) } else { md.len() as f64 };
    }
    total
}

fn show_current() -> anyhow::Result<()> {
    let project_root = find_project_root(&cwd());
    let paths = ensure_project_paths(&project_root);
    log(&format!("\n{}: {}", bold("Project"), green(&project_root)));
    log(&format!("{}: {}\n", dim("Data directory"), paths.data_dir));

    let config = read_global_config(&global_root());
    let projects = list_projects()?;
    let raw = list_raw()?;
    if let Some(i) = projects.iter().position(|p| p.root == project_root) {
        let status = project_embedding_status(Some(&projects[i]), &config)?;
        let c = &status.configured.identity;
        log(&format!("{}: {} ({}d)", dim("Configured embedding"), c.tier, js_number(c.vector_dim)));
        if let Some(b) = &status.built {
            log(&format!("{}: {} ({}d, {})", dim("Built embedding"), b.identity.tier, js_number(b.identity.vector_dim), status.state.as_str()));
        }
        if status.state == State::Legacy
            && let Some(n) = legacy_notice(1, false)
        {
            log(&yellow(&n));
        }
        log(&format!("{}: {}", dim("Mode"), crate::cli::store_access::js_string(&embed_mode(&config))));
        if let Some(last) = raw[i].get("lastIndexed").filter(|v| crate::cli::footer::truthy(Some(v))) {
            let ms = last.as_str().map_or(f64::NAN, date_parse);
            log(&format!("{}: {}", dim("Indexed"), ago(ms)));
        }
        log("");
    }

    for (label, dir) in [("LanceDB", &paths.lancedb_dir), ("Cache", &paths.cache_dir)] {
        let dir = Path::new(dir);
        let Ok(md) = std::fs::metadata(dir) else {
            log(&format!("{label}: {}", dim("not created yet")));
            continue;
        };
        let mtime = md.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map_or(f64::NAN, |d| d.as_millis() as f64);
        log(&format!("{label}: {} {}", green(&format_size(directory_size(dir))), dim(&format!("(updated {})", ago(mtime)))));
    }
    Ok(())
}

fn show_all() -> anyhow::Result<()> {
    let projects = list_projects()?;
    let config = read_global_config(&global_root());
    if projects.is_empty() {
        log("\nNo projects registered yet. Index a project to see it here.");
        return Ok(());
    }
    log("");
    let width = |s: &str| s.encode_utf16().count();
    let name_width = projects.iter().map(|p| width(&p.name)).max().unwrap_or(0).max(8);
    let path_width = projects.iter().map(|p| width(&shorten_path(&p.root))).max().unwrap_or(0).max(12);
    log(&format!(
        "{}  {}  {}  {}",
        bold(&pad_end("Project", name_width)),
        bold(&pad_end("Path", path_width)),
        bold("Dims"),
        bold("Status")
    ));
    let mut legacy = 0;
    let mut stale = 0;
    for p in &projects {
        let state = project_embedding_status(Some(p), &config)?.state;
        legacy += usize::from(state == State::Legacy);
        stale += usize::from(state == State::Stale);
        let status = match state {
            State::Current => green("current"),
            State::Legacy => yellow("legacy"),
            State::Stale => red("stale"),
            _ => dim("unbuilt"),
        };
        log(&format!(
            "{}  {}  {}  {status}",
            pad_end(&p.name, name_width),
            dim(&pad_end(&shorten_path(&p.root), path_width)),
            pad_end(&format!("{}d", js_number(p.vector_dim)), 4),
        ));
    }
    let shown = |k: &str| config.get(k).map_or_else(|| "undefined".into(), crate::cli::store_access::js_string);
    log(&format!(
        "\n{}: {} ({}d), {}",
        dim("Global config"),
        shown("modelTier"),
        shown("vectorDim"),
        crate::cli::store_access::js_string(&embed_mode(&config))
    ));
    if let Some(n) = legacy_notice(legacy, false) {
        log(&yellow(&format!("\n{n}")));
    }
    if stale > 0 {
        log(&yellow(&format!(
            "\n{stale} project(s) use a stale embedding generation. Existing indexes are preserved; run 'gmax repair --rebuild' to rebuild the whole corpus."
        )));
    }
    Ok(())
}
