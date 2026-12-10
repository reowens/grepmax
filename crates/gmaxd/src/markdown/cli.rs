//! `gmaxd doc-status-refresh --root <dir> --store <dir> --meta <meta.lmdb>`:
//! the Markdown status refresh alone, as `initialSync` runs it before
//! coherence, under a shared store lease. Prints
//! `{"marker":bool,"errors":[[path,error],...]}`.

use super::refresh::refresh_markdown_doc_status;
use crate::index::cli::open_meta;
use crate::index::sync::distinct_paths_for_prefix;
use crate::lease::{Options, StoreLease};
use crate::walk::node_path::resolve;
use crate::walk::policy::ProjectFilePolicy;
use crate::walk::walker::WalkState;
use crate::write::table::WriteTable;
use anyhow::{Result, anyhow};
use serde_json::json;

const USAGE: &str = "usage: gmaxd doc-status-refresh --root <dir> --store <dir> --meta <meta.lmdb>";

pub fn run(args: &[(String, String)]) -> Result<()> {
    let need = |k: &str| {
        args.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).ok_or_else(|| anyhow!("--{k} is required\n{USAGE}"))
    };
    let root = resolve(&need("root")?);
    let store = resolve(&need("store")?);
    let meta_path = need("meta")?;
    let prefix = if root.ends_with('/') { root.clone() } else { format!("{root}/") };
    let mut lease = StoreLease::acquire_shared(Options::new(&store).role("gmaxd doc-status-refresh"))?;
    let outcome = (|| {
        let meta = open_meta(&meta_path)?;
        let policy = ProjectFilePolicy::with_options(&root, &["**/.git/**", "**/.gmax/**"], None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(async {
            let db = WriteTable::connect(&store).await?;
            let cached = meta.keys_with_prefix(&prefix)?;
            let vectors = distinct_paths_for_prefix(&db, &prefix).await?;
            let mut state = WalkState::default();
            if let Err(e) =
                refresh_markdown_doc_status(&policy, &meta, &db, &cached, &|p| vectors.contains(p), &mut state, &|| false)
                    .await
            {
                state.errors.push((root.clone(), format!("{e:#}")));
            }
            Ok::<_, anyhow::Error>(json!({"marker": meta.has_doc_status_refresh(&root)?, "errors": state.errors}))
        })
    })();
    let released = lease.release();
    let line = outcome?;
    released?;
    println!("{line}");
    Ok(())
}
