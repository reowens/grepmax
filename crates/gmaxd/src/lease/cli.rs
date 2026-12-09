//! `gmaxd lease`: takes a store lease, holds it and releases it, printing 1
//! JSON line per step. Its twin `check/lease/node-lease.mts` does the same
//! through gmax's own `StoreLease`, so the cross check runs both ways.
//!
//!   gmaxd lease --store <dir> --mode shared|exclusive [--timeout-ms <n>]
//!               [--poll-ms <n>] [--hold-ms <n>] [--role <r>]
//!               [--then upgrade|downgrade] [--then-hold-ms <n>]
//!
//! Lines: `{"event":"acquired",...}`, `{"event":"refused",...}` (exit 3),
//! `{"event":"upgraded"|"downgraded",...}`, `{"event":"released"}`.

use super::{Mode, Options, StoreLease, describe, now_ms};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;

fn emit(v: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

fn acquired(event: &str, lease: &StoreLease, started: i64) -> Value {
    json!({
        "event": event,
        "mode": if lease.mode == Mode::Shared { "shared" } else { "exclusive" },
        "pid": lease.owner.pid,
        "processStart": lease.owner.process_start,
        "nonce": lease.owner.nonce,
        "role": lease.owner.role,
        "waitedMs": now_ms() - started,
    })
}

fn refused(error: &anyhow::Error, started: i64) -> ! {
    let mut v = describe(error);
    v["event"] = json!("refused");
    v["waitedMs"] = json!(now_ms() - started);
    emit(v);
    std::process::exit(3);
}

pub fn run(args: &[(String, String)]) -> Result<()> {
    let get = |k: &str| args.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    let num = |k: &str, d: i64| -> Result<i64> { get(k).map(|v| v.parse::<i64>().map_err(|e| anyhow!("--{k}: {e}"))).unwrap_or(Ok(d)) };
    let store = PathBuf::from(get("store").ok_or_else(|| anyhow!("--store is required"))?);
    let timeout_ms = num("timeout-ms", 10_000)?;
    let poll_ms = num("poll-ms", 50)? as u64;
    let hold_ms = num("hold-ms", 0)?;
    let then_hold_ms = num("then-hold-ms", 0)?;
    let mut options = Options::new(store);
    options.timeout_ms = timeout_ms;
    options.poll_ms = poll_ms;
    options.role = Some(get("role").unwrap_or_else(|| "gmaxd-lease".into()));
    let started = now_ms();
    let lease = match get("mode").as_deref() {
        Some("shared") => StoreLease::acquire_shared(options),
        Some("exclusive") => StoreLease::acquire_exclusive(options),
        _ => bail!("--mode shared|exclusive is required"),
    };
    let mut lease = match lease {
        Ok(l) => l,
        Err(e) => refused(&e, started),
    };
    emit(acquired("acquired", &lease, started));
    std::thread::sleep(std::time::Duration::from_millis(hold_ms.max(0) as u64));
    if let Some(then) = get("then") {
        let started = now_ms();
        let next = match then.as_str() {
            "upgrade" => lease.upgrade(timeout_ms, poll_ms, None),
            "downgrade" => lease.downgrade(timeout_ms, poll_ms),
            other => bail!("--then {other}: upgrade or downgrade"),
        };
        lease = match next {
            Ok(l) => l,
            Err(e) => {
                let _ = lease.release();
                refused(&e, started)
            }
        };
        emit(acquired(if then == "upgrade" { "upgraded" } else { "downgraded" }, &lease, started));
        std::thread::sleep(std::time::Duration::from_millis(then_hold_ms.max(0) as u64));
    }
    lease.release()?;
    emit(json!({"event": "released"}));
    Ok(())
}
