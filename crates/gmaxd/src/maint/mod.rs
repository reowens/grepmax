//! `gmaxd maint`: store maintenance in process through the `lance` crate, in
//! place of `lance-maintenance/prune.py` and `fts.py` (R6-2c).
//!
//! - `--cleanup`: one version cleanup pass (`runVersionCleanup`).
//! - `--fts-refresh`: one bounded full-text batch (`gmax fts-refresh --run`);
//!   `--fts-check` plans it without writing (`--check`), `--fts-status`
//!   reads the receipt, `--coverage` counts what the index does not cover.
//! - `--bounded <helper dir>`: one bounded deleted-row maintenance run
//!   through the native helper (`bounded`); `--bounded-recover` recovers.

pub mod bounded;
pub(crate) mod cleanup;
pub mod compact;
mod fingerprint;
pub mod fts;
pub(crate) mod host;

use anyhow::{Result, anyhow, bail};
use std::path::PathBuf;

const USAGE: &str = "usage:
  gmaxd maint --store <dir with chunks.lance> --cleanup [--max-versions <1-128>]
  gmaxd maint --store <dir> --fts-refresh --expected-version <n> [--acknowledge-uncertain <attempt>]
  gmaxd maint --store <dir> --fts-check --expected-version <n>
  gmaxd maint --store <dir> --fts-status | --coverage
  gmaxd maint --store <dir> --bounded <helper dir> | --bounded-recover <helper dir> [--deadline-ms <n>]";

pub fn main(argv: &[String]) -> Result<()> {
    let mut store = None;
    let mut action = None;
    let mut expected_version = None;
    let mut acknowledge = None;
    let mut max_versions = cleanup::MAX_CLEANUP_VERSIONS;
    let mut helper = None;
    let mut deadline_ms = 90_000u64;
    let mut i = 0;
    while i < argv.len() {
        let value = |i: usize| argv.get(i + 1).cloned().ok_or_else(|| anyhow!("{} needs a value\n{USAGE}", argv[i]));
        match argv[i].as_str() {
            "--store" => store = Some(PathBuf::from(value(i)?)),
            "--expected-version" => expected_version = Some(value(i)?.parse::<u64>()?),
            "--acknowledge-uncertain" => acknowledge = Some(value(i)?),
            "--max-versions" => max_versions = value(i)?.parse()?,
            "--deadline-ms" => deadline_ms = value(i)?.parse()?,
            flag @ ("--bounded" | "--bounded-recover") => {
                helper = Some(PathBuf::from(value(i)?));
                if action.replace(flag.to_string()).is_some() {
                    bail!("choose one action\n{USAGE}");
                }
            }
            flag @ ("--cleanup" | "--fts-refresh" | "--fts-check" | "--fts-status" | "--coverage") => {
                if action.replace(flag.to_string()).is_some() {
                    bail!("choose one action\n{USAGE}");
                }
                i += 1;
                continue;
            }
            other => bail!("unexpected argument {other}\n{USAGE}"),
        }
        i += 2;
    }
    let store = store.ok_or_else(|| anyhow!("--store is required\n{USAGE}"))?;
    crate::storage::lance(&store)?;
    let action = action.ok_or_else(|| anyhow!("an action is required\n{USAGE}"))?;
    if let Some(helper) = helper {
        let which = if action == "--bounded" { "run" } else { "recover" };
        return match bounded::main(&store, &helper, which, std::time::Duration::from_millis(deadline_ms)) {
            Ok(report) => {
                println!("{report}");
                Ok(())
            }
            Err(error) => {
                println!("{}", serde_json::json!({"outcome": "failed", "error": format!("{error:#}")}));
                std::process::exit(1);
            }
        };
    }
    let writes = matches!(action.as_str(), "--cleanup" | "--fts-refresh" | "--fts-check");
    if writes {
        host::apply_limits(action != "--cleanup")?;
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(if writes { 1 } else { 2 }).enable_all().build()?;
    let request = |run: bool, check: bool| fts::Request { run, check, expected_version, acknowledge_uncertain: acknowledge.clone(), interruptible: false };
    let result = rt.block_on(async {
        match action.as_str() {
            "--cleanup" => cleanup::run(&store, max_versions).await,
            "--fts-refresh" => fts::refresh(&store, request(true, false)).await,
            "--fts-check" => fts::refresh(&store, request(false, true)).await,
            "--fts-status" => fts::refresh(&store, request(false, false)).await,
            _ => fts::coverage(&store).await,
        }
    });
    match result {
        Ok(report) => {
            println!("{report}");
            Ok(())
        }
        Err(error) => {
            eprintln!("{}", serde_json::json!({"outcome": "failed", "error": format!("{error:#}")}));
            std::process::exit(1);
        }
    }
}
