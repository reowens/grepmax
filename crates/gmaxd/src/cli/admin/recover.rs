//! `src/commands/recover.ts` and `recoverStore` (`src/lib/store/recovery.ts`).
//! Status reads only the prune receipt. `--check` and `--prune` pass
//! `assertRecoveryAdmission` (the marker, disk headroom, then the strict
//! recovery budget of [`super::budget`]), which off macOS refuses as Node
//! does, gated on the budget's platform. `--prune` then runs Node's
//! `pruneVersions` in-process through `maint::cleanup::prune`, with the
//! recovery admission as its deletion admission. Node prepares a pinned
//! Python runtime first (`prepareCleanupRuntime`); there is none to prepare
//! here, so its setup reservation is taken and released at once, and the
//! prune's reservation stays with this process instead of a helper's. A
//! failed prune reports what Node reports for its failed helper
//! ([`helper_failure`]). The first SIGINT or SIGTERM aborts as Node's
//! `AbortController` does: setup and launch refuse, a running prune stops
//! at its deletion boundary, and the receipt reads uncertain; a second one
//! ends the process.

use super::compact::lstat_quiet;
use super::opt;
use crate::cli::commands::flag;
use crate::cli::out::{error, json_stringify, log, node_fs_error};
use crate::cli::parse::Invocation;
use crate::daemon::commands::llm::js;
use super::budget::{Budget, HELPER_RESOURCE_RESERVE_MB};
use crate::maint::{cleanup, host};
use crate::walk::node_path;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PRUNE_METADATA_HEADROOM_BYTES: u64 = 1024 * 1024;

pub fn run(inv: &Invocation) -> i32 {
    // `process.once("SIGINT" | "SIGTERM", abort)`: the signal that fired
    // gets its default action back, so a second one ends the process.
    let abort = Arc::new(AtomicBool::new(false));
    let aborted = abort.clone();
    crate::sys::process::on_stop(move |fired| {
        aborted.store(true, Ordering::SeqCst);
        unsafe { libc::signal(fired, libc::SIG_DFL) };
    });
    match recover(inv, &abort) {
        Ok(report) => {
            let text = if flag(inv, "json") { json_stringify(&report) } else { super::jsobj::js_pretty(&report) };
            log(&text);
            0
        }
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
    crate::storage::ordinary(store).map_err(|e| e.to_string())?;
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

/// `recoverStore`.
fn recover(inv: &Invocation, abort: &AtomicBool) -> Result<Value, String> {
    let cutoff = match opt(inv, "cutoff").filter(|c| !c.is_empty()) {
        Some(c) => Some(parse_cutoff(c)?),
        None => None,
    };
    let input = crate::paths::resolve(&crate::cli::home::cwd(), opt(inv, "table").unwrap_or(""));
    crate::storage::ordinary(&input).map_err(|e| e.to_string())?;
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
        return Ok(json!({"outcome": "status", "table": table, "state": previous, "fullTableRewriting": "disabled"}));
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
    let budget = Budget::recovery();
    assert_recovery_admission(&store, &budget)?;
    if !prune {
        let (snapshot, mut reservation) = admit_prune(&store, &budget)?;
        reservation.release()?;
        return Ok(json!({
            "outcome": "preflight-passed", "table": table, "state": previous, "host": snapshot,
            "helperReserveMb": HELPER_RESOURCE_RESERVE_MB, "fullTableRewriting": "disabled",
        }));
    }
    let version = js::number(inv.opts.get("version")) as u64;
    let cutoff = cutoff.unwrap_or_default() as i64;
    let ack = opt(inv, "acknowledgeUncertain");
    // No runtime to prepare: the setup charge is admitted and released.
    budget.reserve(HELPER_RESOURCE_RESERVE_MB, "prune-runtime-setup").map_err(|e| e.message)?.release()?;
    if abort.load(Ordering::SeqCst) {
        return Err("Cleanup setup cancelled".into());
    }
    assert_recovery_admission(&store, &budget)?;
    let mut options = crate::lease::Options::new(&store).timeout_ms(1000);
    options.role = Some("explicit-prune-recovery".into());
    let mut lease = crate::lease::StoreLease::acquire_exclusive(options).map_err(|e| match e.downcast_ref::<crate::lease::TimeoutError>() {
        Some(t) => {
            let owners: Vec<String> =
                t.blockers.iter().map(|o| format!("{} pid={}", o.role, crate::cli::out::js_number(o.pid))).collect();
            let owners = if owners.is_empty() { "unverified owner".into() } else { owners.join(", ") };
            format!("Recovery refused: store owners are live or unknown ({owners}); close them separately")
        }
        None => e.to_string(),
    })?;
    let result = (|| {
        if let Some(c) = read_prune_state(&store)?.filter(|c| c["outcome"] == "uncertain")
            && ack != c["attemptId"].as_str()
        {
            return Err(format!(
                "Prune completion is uncertain; inspect and acknowledge attempt {} before retry",
                crate::cli::store_access::js_string(&c["attemptId"])
            ));
        }
        assert_recovery_admission(&store, &budget)?;
        let result = prune_versions(&table, version, cutoff, &lease, ack, abort)?;
        let n = |k: &str| result[k].as_i64().unwrap_or(0);
        Ok(json!({
            "outcome": "verified", "table": table, "state": read_prune_state(&store)?, "result": result,
            "allocatedBytesRecovered": n("allocatedBytesBefore") - n("allocatedBytesAfter"),
            "filesystemFreeBytesChange": n("freeBytesAfter") - n("freeBytesBefore"),
            "fullTableRewriting": "disabled",
        }))
    })();
    let released = lease.release().map_err(|e| e.to_string());
    let value = result?;
    released?;
    Ok(value)
}

/// `assertRecoveryAdmission`: the marker, the metadata headroom, then the
/// budget's host snapshot, which only macOS takes.
fn assert_recovery_admission(store: &str, budget: &Budget) -> Result<Value, String> {
    let marker = node_path::join(&node_path::dirname(store), "autostart-disabled");
    if !lstat_quiet(&marker)?.is_some_and(|m| m.is_file()) {
        return Err("Recovery requires a persistent autostart-disabled file in the store home; close store owners separately".into());
    }
    if !host::available_disk_bytes(Path::new(store)).is_some_and(|free| free >= PRUNE_METADATA_HEADROOM_BYTES) {
        return Err("Prune metadata disk headroom is low or unknown".into());
    }
    let snapshot = budget.check().map_err(|e| e.message)?.filter(|s| s.platform == "darwin");
    let Some(snapshot) = snapshot else {
        return Err("Production recovery admission currently requires macOS host measurements".into());
    };
    if !snapshot.physical_free_mb.is_some_and(|mb| mb.is_finite() && mb >= 0.0) {
        return Err("Measured physical free memory is unavailable".into());
    }
    Ok(snapshot.to_json())
}

/// `admitPrune`: admitted, the helper's 512 MiB reserved, admitted again.
fn admit_prune(store: &str, budget: &Budget) -> Result<(Value, super::budget::Reservation), String> {
    assert_recovery_admission(store, budget)?;
    let mut reservation = budget.reserve(HELPER_RESOURCE_RESERVE_MB, "prune-helper").map_err(|e| e.message)?;
    match assert_recovery_admission(store, budget) {
        Ok(snapshot) => Ok((snapshot, reservation)),
        Err(e) => {
            let _ = reservation.release();
            Err(e)
        }
    }
}

/// `pruneVersions(runtime, table, version, cutoff, {lease,
/// acknowledgeUncertain})` with no version cap: the attempt receipt, the
/// prune under a fresh recovery admission, the result checks, then the
/// completed or uncertain receipt.
fn prune_versions(
    table: &str,
    version: u64,
    cutoff: i64,
    lease: &crate::lease::StoreLease,
    ack: Option<&str>,
    abort: &AtomicBool,
) -> Result<Value, String> {
    if !(1..=9_007_199_254_740_991).contains(&version) || cutoff > host::now_ms() {
        return Err("Invalid prune version or future cutoff".into());
    }
    let table = std::fs::canonicalize(table).map_err(|e| node_fs_error(&e, "realpath", table, None))?;
    if table.extension().is_none_or(|e| e != "lance") || !table.is_dir() {
        return Err("Pruning requires a local Lance table".into());
    }
    if abort.load(Ordering::SeqCst) {
        return Err("Cleanup cancelled before launch".into());
    }
    let store = node_path::dirname(&table.to_string_lossy());
    let store_dir = Path::new(&store);
    let owner = lease.check();
    owner.verify(store_dir).map_err(|e| e.to_string())?;
    let previous = read_prune_state(&store)?;
    if let Some(p) = previous.as_ref().filter(|p| p["outcome"] == "uncertain")
        && ack != p["attemptId"].as_str()
    {
        return Err(format!(
            "Previous prune completion is uncertain; explicit acknowledgement required for attempt {}",
            crate::cli::store_access::js_string(&p["attemptId"])
        ));
    }
    let budget = Budget::recovery();
    let (_, mut admission) = admit_prune(&store, &budget)?;
    let identity = host::realpath(store_dir).map_err(|e| e.to_string())?;
    let mut attempt = json!({
        "schemaVersion": 1,
        "storeIdentity": host::identity_string(&identity),
        "attemptId": uuid::Uuid::new_v4().to_string(),
        "version": version,
        "cutoffMs": cutoff,
        "startedAt": host::now_ms(),
        "outcome": "running",
    });
    let prior = previous.as_ref().and_then(|p| if p["outcome"] == "uncertain" { p.get("attemptId") } else { p.get("previousUncertainAttemptId") });
    if let Some(prior) = prior.filter(|v| !v.is_null()) {
        attempt["previousUncertainAttemptId"] = prior.clone();
    }
    let outcome = (|| {
        cleanup::write_prune_state(&attempt).map_err(|e| (true, e.to_string()))?;
        let approved = std::cell::Cell::new(false);
        let admit = || {
            assert_recovery_admission(&store, &budget)
                .map(|_| approved.set(true))
                .map_err(|_| anyhow::anyhow!("Prune deletion admission refused; cleanup completion is uncertain"))
        };
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().map_err(|e| (true, e.to_string()))?;
        let r = rt.block_on(cleanup::prune(store_dir, &table, version, cutoff, None, &owner, Some(abort), &admit));
        // Node's `stop` decides the outcome whatever the helper does next.
        if abort.load(Ordering::SeqCst) {
            return Err((true, "Cleanup cancelled; cleanup completion is uncertain".into()));
        }
        let r = r.map_err(|e| (true, helper_failure(&e.to_string(), approved.get())))?;
        let counts = ["fragments", "bytesRemoved", "versionsRemoved", "fileBytesBefore", "fileBytesAfter",
            "allocatedBytesBefore", "allocatedBytesAfter", "freeBytesBefore", "freeBytesAfter"];
        if r["engine"] != "15.0.0" || r["version"] != version || r["rewritten"] != false || !counts.iter().all(|k| r[*k].as_u64().is_some()) {
            return Err((true, "Invalid prune-only cleanup result; cleanup completion is uncertain".into()));
        }
        owner.verify(store_dir).map_err(|e| (true, e.to_string()))?;
        Ok(r)
    })();
    let _ = admission.release();
    match outcome {
        Ok(result) => {
            attempt["outcome"] = json!("completed");
            attempt["finishedAt"] = json!(host::now_ms());
            attempt["result"] = result.clone();
            cleanup::write_prune_state(&attempt).map_err(|e| e.to_string())?;
            Ok(result)
        }
        Err((written, message)) => {
            if written {
                attempt["outcome"] = json!("uncertain");
                attempt["finishedAt"] = json!(host::now_ms());
                if cleanup::write_prune_state(&attempt).is_err() {
                    return Err("Prune completion is uncertain; durable outcome could not be recorded".into());
                }
            }
            Err(message)
        }
    }
}

/// `runCleanupProcess`'s rejection for a helper that failed: a reason it
/// stopped the helper for keeps its text (each ends "completion is
/// uncertain"); a failure before the deletion admission was `approved` is
/// "not admitted"; any other is the helper exiting 1 (Python's uncaught
/// `ValueError`) with 1 whitelisted category read from its text, never the
/// text itself, which can carry paths.
fn helper_failure(message: &str, approved: bool) -> String {
    if message.ends_with("completion is uncertain") {
        return message.to_string();
    }
    if !approved {
        return "Prune deletion was not admitted; completion is uncertain".into();
    }
    let any = |pattern: &str| regex::Regex::new(&format!("(?i){pattern}")).is_ok_and(|r| r.is_match(message));
    let detail = if any(r"lockfile.*(?:needs|updated|out.of.date)|locked.*(?:changed|update)") {
        "locked project/runtime mismatch"
    } else if any(r"no space left|ENOSPC") {
        "disk full"
    } else if any(r"no (?:python|interpreter)|python.*(?:not found|unavailable)") {
        "compatible Python unavailable"
    } else if any(r"failed to (?:download|fetch)|connection refused|network|cache missing") {
        "download, network or cache unavailable"
    } else if any(r"exclusive (?:lease|ownership)|shared store owners") {
        "exclusive ownership verification failed"
    } else if any(r"protected state|table changed|state.*changed") {
        "current/protected state verification failed"
    } else {
        "unclassified child failure"
    };
    format!("Cleanup process exited (1): {detail}; cleanup completion is uncertain")
}

#[cfg(test)]
mod tests {
    use super::{helper_failure, parse_cutoff};

    #[test]
    fn a_failed_prune_reads_as_nodes_failed_helper() {
        let cancelled = "Cleanup cancelled; cleanup completion is uncertain";
        assert_eq!(helper_failure(cancelled, false), cancelled);
        assert_eq!(helper_failure("Table changed before cleanup", false), "Prune deletion was not admitted; completion is uncertain");
        assert_eq!(
            helper_failure("Table or exclusive ownership changed at deletion boundary", true),
            "Cleanup process exited (1): exclusive ownership verification failed; cleanup completion is uncertain"
        );
        assert_eq!(
            helper_failure("Protected state changed; no retry", true),
            "Cleanup process exited (1): current/protected state verification failed; cleanup completion is uncertain"
        );
        assert_eq!(
            helper_failure("IO error: No space left on device (os error 28) at /x/y.lance", true),
            "Cleanup process exited (1): disk full; cleanup completion is uncertain"
        );
        assert_eq!(helper_failure("lance: /x/y missing", true), "Cleanup process exited (1): unclassified child failure; cleanup completion is uncertain");
    }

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
