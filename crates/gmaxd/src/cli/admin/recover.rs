//! `src/commands/recover.ts`: `recoverStore`'s status and refusals. Status
//! reads only the prune receipt. `--check` and `--prune` pass the marker and
//! disk admission, then need macOS host measurements: on macOS the rest
//! (sampling, the prune helper) goes to Node; elsewhere it refuses as Node
//! does.

use super::compact::lstat_quiet;
use super::opt;
use crate::cli::commands::flag;
use crate::cli::out::{error, json_stringify, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::js;
use crate::maint::{cleanup, host};
use crate::walk::node_path;
use serde_json::{Value, json};
use std::path::Path;

const PRUNE_METADATA_HEADROOM_BYTES: u64 = 1024 * 1024;

pub fn run(inv: &Invocation) -> i32 {
    match recover(inv) {
        Ok(Some(report)) => {
            let text = if flag(inv, "json") { json_stringify(&report) } else { serde_json::to_string_pretty(&report).unwrap_or_default() };
            log(&text);
            0
        }
        Ok(None) => crate::cli::hand_off(),
        Err(message) => {
            // The catch: the receipt beside the table as given, or "unverified".
            let state = std::fs::canonicalize(opt(inv, "table").unwrap_or(""))
                .ok()
                .and_then(|t| read_prune_state(&node_path::dirname(&t.to_string_lossy())).ok())
                .map_or_else(|| json!("unverified"), |s| s.unwrap_or(Value::Null));
            let uncertain = state == "unverified" || state.get("outcome").is_some_and(|o| o == "uncertain");
            let outcome = if uncertain { "uncertain" } else { "refused" };
            error(&json_stringify(&json!({"outcome": outcome, "error": message, "state": state})));
            1
        }
    }
}

/// `parseRecoveryCutoff`: an absolute ISO timestamp with a zone, naming a
/// real calendar time; its epoch milliseconds.
fn parse_cutoff(value: &str) -> Result<f64, String> {
    let shape = "--cutoff requires an absolute ISO timestamp with timezone";
    let b = value.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = value.get(r)?;
        s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse().ok())?
    };
    let fixed = b.len() >= 19 && [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')].iter().all(|(i, c)| b[*i] == *c);
    let parts = [digits(0..4), digits(5..7), digits(8..10), digits(11..13), digits(14..16), digits(17..19)];
    if !fixed || parts.iter().any(Option::is_none) {
        return Err(shape.into());
    }
    let [y, mo, d, h, mi, s] = parts.map(Option::unwrap);
    let mut rest = &value[19..];
    let mut ms = 0.0;
    if let Some(frac) = rest.strip_prefix('.') {
        let n = frac.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=3).contains(&n) {
            return Err(shape.into());
        }
        ms = format!("0.{}", &frac[..n]).parse::<f64>().unwrap_or(0.0) * 1000.0;
        rest = &frac[n..];
    }
    let offset_min = match rest.as_bytes() {
        [b'Z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (Some(oh), Some(om)) = (digits(value.len() - 5..value.len() - 3), digits(value.len() - 2..value.len())) else {
                return Err(shape.into());
            };
            if oh > 23 || om > 59 {
                return Err("--cutoff is not a valid calendar timestamp".into());
            }
            if *sign == b'+' { oh * 60 + om } else { -(oh * 60 + om) }
        }
        _ => return Err(shape.into()),
    };
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days_in_month = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month[(mo - 1) as usize] || h > 23 || mi > 59 || s > 59 {
        return Err("--cutoff is not a valid calendar timestamp".into());
    }
    let days = days_from_civil(y, mo, d);
    Ok(((days * 86_400 + h * 3600 + mi * 60 + s - offset_min * 60) * 1000) as f64 + ms.round())
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `readPruneState`: the file checks and `JSON.parse` with Node's messages,
/// then `cleanup::read_prune_state` for the fields and the uncertain reading.
fn read_prune_state(store: &str) -> Result<Option<Value>, String> {
    let identity = std::fs::canonicalize(store).map_err(|e| node_fs_error(&e, "realpath", store, None))?;
    let identity = identity.to_string_lossy().into_owned();
    let file = node_path::join(&identity, ".gmax-prune-state.json");
    let stat = match std::fs::symlink_metadata(&file) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(node_fs_error(&e, "lstat", &file, None)),
    };
    if !stat.is_file() || stat.len() > 16 * 1024 {
        return Err("Prune state is unverified or oversized".into());
    }
    let text = std::fs::read_to_string(&file).map_err(|e| node_fs_error(&e, "open", &file, None))?;
    if let Err(e) = serde_json::from_str::<Value>(&text) {
        return Err(crate::js_json::parse_error(&text).unwrap_or_else(|| e.to_string()));
    }
    cleanup::read_prune_state(Path::new(&identity)).map_err(|e| format!("{e:#}"))
}

/// `recoverStore` to its host sampling. `None` hands the rest to Node.
fn recover(inv: &Invocation) -> Result<Option<Value>, String> {
    let cutoff = match opt(inv, "cutoff").filter(|c| !c.is_empty()) {
        Some(c) => Some(parse_cutoff(c)?),
        None => None,
    };
    let input = crate::paths::resolve(&crate::cli::home::cwd(), opt(inv, "table").unwrap_or(""));
    let stat = std::fs::symlink_metadata(&input).map_err(|e| node_fs_error(&e, "lstat", &input, None))?;
    if !stat.is_dir() || !input.ends_with(".lance") {
        return Err("Recovery requires an existing local Lance table directory, without a table symlink".into());
    }
    let table = std::fs::canonicalize(&input).map_err(|e| node_fs_error(&e, "realpath", &input, None))?;
    let table = table.to_string_lossy().into_owned();
    let store = node_path::dirname(&table);
    let previous = read_prune_state(&store)?;
    let (prune, check) = (flag(inv, "prune"), flag(inv, "check"));
    if !prune && !check {
        return Ok(Some(json!({"outcome": "status", "table": table, "state": previous, "fullTableRewriting": "disabled"})));
    }
    if prune {
        let version = js::number(inv.opts.get("version"));
        let version_ok = version >= 1.0 && version.fract() == 0.0 && version <= 9_007_199_254_740_991.0;
        if !version_ok || !cutoff.is_some_and(|c| c <= host::now_ms() as f64) {
            return Err("Explicit prune requires a positive --version and a real, nonfuture --cutoff".into());
        }
        if let Some(p) = previous.as_ref().filter(|p| p["outcome"] == "uncertain") {
            let attempt = p["attemptId"].as_str().unwrap_or("");
            if opt(inv, "acknowledgeUncertain") != Some(attempt) {
                return Err(format!(
                    "Previous prune completion is uncertain; inspect retained state, then use --acknowledge-uncertain {attempt} for a verified explicit retry"
                ));
            }
        }
    }
    // `assertRecoveryAdmission`: the marker, the metadata headroom, then the
    // budget's host snapshot, which only macOS takes.
    let marker = node_path::join(&node_path::dirname(&store), "autostart-disabled");
    if !lstat_quiet(&marker)?.is_some_and(|m| m.is_file()) {
        return Err("Recovery requires a persistent autostart-disabled file in the store home; close store owners separately".into());
    }
    if !host::available_disk_bytes(Path::new(&store)).is_some_and(|free| free >= PRUNE_METADATA_HEADROOM_BYTES) {
        return Err("Prune metadata disk headroom is low or unknown".into());
    }
    if cfg!(target_os = "macos") {
        return Ok(None);
    }
    Err("Production recovery admission currently requires macOS host measurements".into())
}

#[cfg(test)]
mod tests {
    use super::parse_cutoff;

    #[test]
    fn cutoffs_parse_as_javascript_dates_do() {
        assert_eq!(parse_cutoff("2026-01-02T03:04:05Z"), Ok(1_767_323_045_000.0));
        assert_eq!(parse_cutoff("2026-01-02T03:04:05.5+01:00"), Ok(1_767_319_445_500.0));
        assert_eq!(parse_cutoff("2024-02-29T00:00:00-00:30"), Ok(1_709_166_600_000.0));
        assert_eq!(parse_cutoff("2026-01-02T03:04:05+23:59"), Ok(1_767_236_705_000.0));
        assert_eq!(parse_cutoff("0000-01-01T00:00:00Z"), Ok(-62_167_219_200_000.0));
        assert!(parse_cutoff("2026-01-02T03:04:05+24:00").unwrap_err().contains("valid calendar"));
        assert!(parse_cutoff("2026-00-10T00:00:00Z").unwrap_err().contains("valid calendar"));
        assert!(parse_cutoff("2026-02-29T00:00:00Z").unwrap_err().contains("valid calendar"));
        assert!(parse_cutoff("2026-01-02T24:00:00Z").unwrap_err().contains("valid calendar"));
        assert!(parse_cutoff("2026-01-02T03:04:05").unwrap_err().contains("with timezone"));
        assert!(parse_cutoff("2026-01-02T03:04:05.1234Z").unwrap_err().contains("with timezone"));
        assert!(parse_cutoff("yesterday").unwrap_err().contains("with timezone"));
    }
}
