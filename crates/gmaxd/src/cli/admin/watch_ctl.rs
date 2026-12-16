//! `gmax watch status`, `watch stop` and `watch restart`
//! (`src/commands/watch.ts`). `status` reads a per-project watcher's entry
//! whole as msgpackr reads it (`watcher_store::decode::read_nested`), its
//! built-in extension values (a Date, a BigInt, a Set, ...) included, and
//! prints each as Node's template strings do; on an entry Node's read or
//! printing throws on it fails as Node does. `watch pin` and `unpin`
//! take and drop the daemon's pin lease on a registered project.

use super::daemon_restart::{RestartResult, format_restart_result, restart_daemon, spawn_daemon_process, systemd_service_unit};
use super::js_str;
use super::procs::{is_process_running, kill_process, list_watchers, unregister_watcher, watcher_for_project};
use crate::cli::commands::{flag, iso, date_parse};
use crate::cli::footer::{format_index_state_footer, format_watch_queue, truthy};
use crate::cli::ipc;
use crate::cli::out::{error, js_number, json_stringify, log, warn};
use crate::cli::parse::Invocation;
use crate::cli::store_access::{daemon_bypassed, js_string, store_write_denied_notice};
use crate::daemon::watcher_store::js::{Js, Thrown};
use serde_json::{Value, json};
use std::time::Duration;

pub fn run(inv: &Invocation) -> i32 {
    match inv.path.get(1).copied() {
        Some("status") => status(),
        Some("stop") => stop(flag(inv, "all")),
        Some("restart") => restart(flag(inv, "json")),
        Some("pin") => pin(inv, true),
        Some("unpin") => pin(inv, false),
        // The parser refuses any other word: "too many arguments for 'watch'".
        other => unreachable!("watch subcommand {other:?}"),
    }
}

/// `PIN_HOLDER` (`lib/daemon/watch-leases.ts`).
const PIN_HOLDER: &str = "pin";

/// `watch pin [dir]` and `watch unpin [dir]`: the project at `dir` (default
/// the current one) must be registered; then the pin lease is asked for or
/// released. A daemon that answers a pin without `pinned` took it as a plain
/// lease, which is released again.
fn pin(inv: &Invocation, pinned: bool) -> i32 {
    let target = crate::paths::resolve(&crate::cli::home::cwd(), super::opt_arg(inv, 0).unwrap_or("."));
    let root = crate::cli::project::find_project_root(&target);
    if pinned && (crate::walk::private::blocked(&target) || crate::walk::private::blocked(&root)) {
        error(crate::walk::private::REFUSAL);
        return 1;
    }
    match crate::cli::project::list_projects() {
        Err(e) => return crate::cli::commands::uncaught(e),
        Ok(projects) if !projects.iter().any(|p| p.root == root) => {
            error(&format!("Project not registered. Run: gmax add {root}"));
            return 1;
        }
        Ok(projects) if pinned && projects.iter().any(|p| p.root == root && p.status.as_deref() == Some("registered")) => {
            error("Registered without indexing. Run gmax index to start indexing.");
            return 1;
        }
        Ok(_) => {}
    }
    let unwatch = json!({"cmd": "unwatch", "root": root, "holder": PIN_HOLDER});
    if !pinned {
        let resp = ipc::send(&unwatch, None);
        if !ok(&resp) {
            error(&format!("Unpin failed: {}", or(resp.get("error"), "daemon did not answer")));
            return 1;
        }
        log(&format!("Unpinned {root}."));
        return 0;
    }
    let resp = ipc::send(&json!({"cmd": "watch", "root": root, "holder": PIN_HOLDER, "pinned": true}), Some(120_000));
    if !ok(&resp) {
        error(&format!("Pin failed: {}", or(resp.get("error"), "daemon did not answer")));
        return 1;
    }
    if resp.get("pinned") != Some(&Value::Bool(true)) {
        ipc::send(&unwatch, None);
        error("The running daemon does not support pins. Run: gmax watch restart");
        return 1;
    }
    log(&format!("Pinned {root}: the daemon watches it until unpinned."));
    0
}

fn ok(v: &Value) -> bool {
    v.get("ok") == Some(&Value::Bool(true))
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// `${v ?? fallback}`.
fn or(v: Option<&Value>, fallback: &str) -> String {
    match v {
        None | Some(Value::Null) => fallback.into(),
        Some(v) => js_string(v),
    }
}

/// `new Date(v).toISOString()` for a number or a date string.
fn iso_of(v: &Value) -> String {
    match v {
        Value::String(s) => iso(date_parse(s)),
        other => iso(other.as_f64().unwrap_or(f64::NAN)),
    }
}

/// `formatWatcherRecovery(state)` (`index-state-footer.ts`).
pub fn format_watcher_recovery(state: Option<&Value>) -> Option<String> {
    let s = state.filter(|v| truthy(Some(v)))?;
    let scan = s.get("lastScan").filter(|v| !v.is_null());
    let exclusions = match s.get("exclusions").filter(|v| truthy(Some(v))) {
        Some(e) => format!(
            "{}:{}+{}:{}",
            if truthy(e.get("attached")) { "attached" } else { "detached" },
            js_str(e.get("literalCount")),
            js_str(e.get("filterCount")),
            js_str(e.get("fingerprint"))
        ),
        None => "unknown".into(),
    };
    Some(format!(
        "gaps={} covered={} outstanding={} terminalErrors={} reconciliationNeeded={} scan={}/{} exclusions={exclusions}",
        js_str(s.get("gapCount")),
        js_str(s.get("coveredGapCount")),
        js_str(s.get("outstandingGapCount")),
        js_str(s.get("terminalErrorCount")),
        js_str(s.get("reconciliationNeeded")),
        or(scan.and_then(|l| l.get("id")), "none"),
        or(scan.and_then(|l| l.get("outcome")), "none"),
    ))
}

/// The daemon block of `watch status` for an `ok` status answer.
fn daemon_lines(resp: &Value) -> Vec<String> {
    let mut lines = vec![];
    let uptime = (resp.get("uptime").and_then(Value::as_f64).unwrap_or(f64::NAN) / 60.0).floor();
    lines.push(format!("Daemon (PID: {}, uptime: {}m):", js_str(resp.get("pid")), js_number(uptime)));
    if let Some(mlx) = resp.get("mlx").filter(|v| truthy(Some(v))) {
        let pid = if truthy(mlx.get("pid")) { format!(", PID {}", js_str(mlx.get("pid"))) } else { String::new() };
        let err = if truthy(mlx.get("error")) { format!(" — {}", js_str(mlx.get("error"))) } else { String::new() };
        lines.push(format!("  MLX: {} ({}{pid}){err}", js_str(mlx.get("state")), js_str(mlx.get("model"))));
    }
    let projects = resp.get("projects").and_then(Value::as_array).cloned().unwrap_or_default();
    for p in &projects {
        lines.push(format!("  - {} [{}]", js_str(p.get("root")), js_str(p.get("status"))));
        let state = p.get("indexState");
        if let Some(health) = format_index_state_footer(state, true) {
            lines.push(format!("    {health}"));
        }
        let state = state.filter(|v| truthy(Some(v)));
        if let Some(queue) = state.and_then(|s| s.get("queue")).filter(|q| truthy(Some(q))) {
            lines.push(format!("    queue: {}", format_watch_queue(queue)));
        }
        if let Some(s) = state {
            let reconciled = s.get("lastReconciledAt").filter(|v| truthy(Some(v))).map_or_else(|| "unknown".into(), iso_of);
            let reason = if truthy(s.get("watcherReason")) { format!(" reason=\"{}\"", js_str(s.get("watcherReason"))) } else { String::new() };
            lines.push(format!(
                "    watcher={} overflows={} lastReconciled={reconciled} catchupMs={}{reason}",
                or(s.get("watcherMode"), "unknown"),
                or(s.get("overflowCount"), "0"),
                or(s.get("catchupMs"), "unknown"),
            ));
        }
        if let Some(recovery) = format_watcher_recovery(state.and_then(|s| s.get("watcherRecovery"))) {
            lines.push(format!("    recovery: {recovery}"));
        }
    }
    if projects.is_empty() {
        lines.push("  (no projects)".into());
    }
    lines
}

/// `watch status`.
fn status() -> i32 {
    let resp = ipc::send(&json!({"cmd": "status"}), None);
    let daemon_pid = if ok(&resp) { resp.get("pid").and_then(Value::as_f64) } else { None };
    let watchers: Vec<_> = list_watchers().into_iter().filter(|w| !ok(&resp) || w.pid() != daemon_pid).collect();
    // An entry Node's `listWatchers` throws on ends the command after the
    // daemon's lines, as Node's uncaught error does.
    let unread = watchers.iter().find_map(|w| w.unread.clone());
    let mut lines = if ok(&resp) { daemon_lines(&resp) } else { vec![] };
    if let Some(line) = unread {
        return thrown(lines, &line);
    }
    if !watchers.is_empty() {
        lines.push("Per-project watchers:".into());
        for w in &watchers {
            if let Err(t) = watcher_lines(&w.value(), &mut lines) {
                return thrown(lines, &t.line());
            }
        }
    }
    if !ok(&resp) && watchers.is_empty() {
        lines.push("No running watchers.".into());
    }
    for line in lines {
        log(&line);
    }
    0
}

/// The lines printed so far, then the error Node leaves uncaught, which
/// starts with `line`.
fn thrown(lines: Vec<String>, line: &str) -> i32 {
    for l in lines {
        log(&l);
    }
    error(line);
    1
}

/// 1 per-project watcher's lines in `watch status`, from the entry as Node
/// reads it (msgpackr's extension values included); `Err` is what Node's
/// loop throws at it, after the lines already pushed.
fn watcher_lines(w: &Js, lines: &mut Vec<String>) -> Result<(), Thrown> {
    let age = ((now_ms() - w.get("startTime").to_number()?) / 60000.0).floor();
    lines.push(format!("  - PID: {} | Root: {} | Running: {}m", w.get("pid").to_str(), w.get("projectRoot").to_str(), js_number(age)));
    let state = w.get("indexState");
    let Some(recovery) = recovery_line(state.opt("watcherRecovery")) else { return Ok(()) };
    let at = w.get("indexStateAt");
    let sample = if at.truthy() { at.iso()? } else { "unknown".into() };
    lines.push(format!("    health sample: {sample}"));
    lines.push(format!("    recovery: {recovery}"));
    let queue = state.opt("queue");
    if queue.truthy() {
        lines.push(format!("    queue: {}", queue_line(queue)?));
    }
    Ok(())
}

/// `formatWatcherRecovery(state)` over a value as Node reads it.
fn recovery_line(s: &Js) -> Option<String> {
    if !s.truthy() {
        return None;
    }
    let or = |v: &Js, d: &str| if v.nullish() { d.to_string() } else { v.to_str() };
    let scan = s.get("lastScan");
    let e = s.get("exclusions");
    let exclusions = if e.truthy() {
        format!(
            "{}:{}+{}:{}",
            if e.get("attached").truthy() { "attached" } else { "detached" },
            e.get("literalCount").to_str(),
            e.get("filterCount").to_str(),
            e.get("fingerprint").to_str()
        )
    } else {
        "unknown".into()
    };
    Some(format!(
        "gaps={} covered={} outstanding={} terminalErrors={} reconciliationNeeded={} scan={}/{} exclusions={exclusions}",
        s.get("gapCount").to_str(),
        s.get("coveredGapCount").to_str(),
        s.get("outstandingGapCount").to_str(),
        s.get("terminalErrorCount").to_str(),
        s.get("reconciliationNeeded").to_str(),
        or(scan.opt("id"), "none"),
        or(scan.opt("outcome"), "none"),
    ))
}

/// `formatWatchQueue(queue)` over a value as Node reads it; a BigInt age
/// throws at its division.
fn queue_line(q: &Js) -> Result<String, Thrown> {
    let age = match q.get("oldestLiveEditAgeMs") {
        Js::Null => "none".to_string(),
        v => format!("{}s", js_number((v.to_number()? / 1000.0).ceil())),
    };
    Ok(format!(
        "live={} catchup={} cleanup={} active={} oldestLiveEdit={age}",
        q.get("live").to_str(),
        q.get("catchup").to_str(),
        q.get("cleanup").to_str(),
        q.get("activeFiles").to_str(),
    ))
}

/// `ps -o command= -p <ppid>`, trimmed, or `?`.
fn parent_cmd() -> String {
    let ppid = crate::sys::process::parent_pid();
    match std::process::Command::new("ps").args(["-o", "command=", "-p", &ppid.to_string()]).stderr(std::process::Stdio::null()).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => "?".into(),
    }
}

/// The `shutdown` command `watch stop` and `watch restart` send.
fn shutdown_command(reason: &str) -> Value {
    let ppid = crate::sys::process::parent_pid();
    json!({
        "cmd": "shutdown",
        "reason": reason,
        "from_pid": std::process::id(),
        "from_ppid": ppid,
        "from_argv": std::env::args().take(4).collect::<Vec<_>>(),
        "from_parent_cmd": parent_cmd(),
    })
}

/// `watch stop [--all]`.
fn stop(all: bool) -> i32 {
    let mut stopped_daemon = false;
    let mut daemon_pid = None;
    if ipc::is_running(None) {
        daemon_pid = ipc::read_pid().map(|p| p as f64);
        ipc::send(&shutdown_command("gmax-watch-stop"), None);
        if let Some(pid) = daemon_pid {
            for _ in 0..100 {
                if !is_process_running(pid) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        log("Daemon stopped.");
        stopped_daemon = true;
    }
    if all {
        let mut seen = vec![];
        for w in list_watchers() {
            let Some(pid) = w.pid() else { continue };
            if daemon_pid == Some(pid) || seen.contains(&pid) {
                continue;
            }
            seen.push(pid);
            let killed = kill_process(pid);
            unregister_watcher(pid);
            if !killed {
                warn(&format!("Warning: PID {} did not exit after SIGKILL", js_number(pid)));
            }
        }
        if !seen.is_empty() {
            log(&format!("Stopped {} per-project watcher(s).", seen.len()));
        } else if !stopped_daemon {
            log("No running watchers.");
        }
        return 0;
    }
    let root = crate::cli::project::find_project_root(".");
    let Some(watcher) = watcher_for_project(&root) else {
        if !stopped_daemon {
            log("No watcher running for this project.");
        }
        return 0;
    };
    let killed = kill_process(watcher.pid);
    unregister_watcher(watcher.pid);
    if killed {
        log(&format!("Stopped watcher (PID: {})", js_number(watcher.pid)));
    } else {
        warn(&format!("Warning: watcher PID {} did not exit", js_number(watcher.pid)));
    }
    0
}

fn num_or_null(v: Option<f64>) -> Value {
    v.map_or(Value::Null, |n| json!(n))
}

/// `JSON.stringify(result)` of a `RestartResult`.
fn restart_json(r: &RestartResult) -> String {
    let mut v = json!({
        "ok": r.ok,
        "previousPid": num_or_null(r.previous_pid),
        "stoppedVia": if r.stopped_via_ipc { json!("ipc") } else { Value::Null },
        "pid": num_or_null(r.pid),
        "version": r.version.as_deref().map_or(Value::Null, |s| json!(s)),
        "workers": num_or_null(r.workers),
        "workerThreads": num_or_null(r.worker_threads),
        "adopted": r.adopted,
        "readyMs": num_or_null(r.ready_ms.map(|ms| ms as f64)),
    });
    if let Some(e) = &r.error {
        v["error"] = json!(e);
    }
    json_stringify(&v)
}

/// `watch restart [--json]`.
fn restart(as_json: bool) -> i32 {
    let emit = |r: &RestartResult| {
        if as_json {
            log(&restart_json(r));
        } else if r.ok {
            log(&format_restart_result(r));
        } else {
            error(&format_restart_result(r));
        }
    };
    let refuse = |message: String| {
        emit(&RestartResult { error: Some(message), ..Default::default() });
        2
    };
    if ipc::gemma2_profile() {
        return refuse("Gemma profiles run in-process; daemon restart is disabled".into());
    }
    if daemon_bypassed() {
        return refuse("GMAX_NO_DAEMON=1 is set, so gmax started no daemon or watcher; unset GMAX_NO_DAEMON to restart the daemon".into());
    }
    if let Some(denied) = ipc::daemon_start_denied_reason() {
        return refuse(format!("{denied}; preserving containment"));
    }
    if std::env::var("GMAX_SECONDARY_STORE").as_deref() == Ok("1") {
        return refuse("this project's index lives on an external drive and never runs a daemon".into());
    }
    if let Some(denied) = store_write_denied_notice() {
        return refuse(denied);
    }
    if let Some(unit) = ipc::read_pid().and_then(|pid| systemd_service_unit(&pid.to_string())) {
        return refuse(format!("the daemon runs as {}, which holds its limits; restart it with: {}", unit.name, unit.restart));
    }
    let result = restart_daemon(&shutdown_command("gmax-watch-restart"), false, || spawn_daemon_process(false).ok().map(|s| s.pid));
    emit(&result);
    if result.ok { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_and_status_lines_match_node() {
        assert_eq!(format_watcher_recovery(None), None);
        let full = json!({"gapCount": 2, "coveredGapCount": 1, "outstandingGapCount": 1, "terminalErrorCount": 0, "reconciliationNeeded": true,
            "lastScan": {"id": "s1", "outcome": "complete"}, "exclusions": {"attached": true, "literalCount": 3, "filterCount": 4, "fingerprint": "ab"}});
        assert_eq!(format_watcher_recovery(Some(&full)).unwrap(), "gaps=2 covered=1 outstanding=1 terminalErrors=0 reconciliationNeeded=true scan=s1/complete exclusions=attached:3+4:ab");
        let bare = json!({"gapCount": 0});
        assert_eq!(
            format_watcher_recovery(Some(&bare)).unwrap(),
            "gaps=0 covered=undefined outstanding=undefined terminalErrors=undefined reconciliationNeeded=undefined scan=none/none exclusions=unknown"
        );
        let resp = json!({"ok": true, "pid": 41, "uptime": 125.5, "mlx": {"state": "running", "model": "m", "pid": 9, "error": "e"}, "projects": [
            {"root": "/r", "status": "watching", "indexState": {"watcherMode": "native", "lastReconciledAt": 0, "catchupMs": 12, "watcherReason": "x",
                "queue": {"live": 1, "catchup": 0, "cleanup": 0, "activeFiles": 1, "oldestLiveEditAgeMs": 1500}, "watcherRecovery": bare}},
            {"root": "/s", "status": "pending"}]});
        assert_eq!(daemon_lines(&resp), [
            "Daemon (PID: 41, uptime: 2m):",
            "  MLX: running (m, PID 9) — e",
            "  - /r [watching]",
            "    queue: live=1 catchup=0 cleanup=0 active=1 oldestLiveEdit=2s",
            "    watcher=native overflows=0 lastReconciled=unknown catchupMs=12 reason=\"x\"",
            "    recovery: gaps=0 covered=undefined outstanding=undefined terminalErrors=undefined reconciliationNeeded=undefined scan=none/none exclusions=unknown",
            "  - /s [pending]",
        ]);
        assert_eq!(daemon_lines(&json!({"ok": true, "pid": 3, "projects": []})), ["Daemon (PID: 3, uptime: NaNm):", "  (no projects)"]);
    }

    #[test]
    fn restart_json_matches_node() {
        let refused = RestartResult { error: Some("x".into()), ..Default::default() };
        assert_eq!(
            restart_json(&refused),
            r#"{"ok":false,"previousPid":null,"stoppedVia":null,"pid":null,"version":null,"workers":null,"workerThreads":null,"adopted":false,"readyMs":null,"error":"x"}"#
        );
        let done = RestartResult { ok: true, previous_pid: Some(12.0), stopped_via_ipc: true, pid: Some(34.0), version: Some("1.2.3".into()), workers: Some(1.0), worker_threads: Some(2.0), ready_ms: Some(250), ..Default::default() };
        assert_eq!(
            restart_json(&done),
            r#"{"ok":true,"previousPid":12,"stoppedVia":"ipc","pid":34,"version":"1.2.3","workers":1,"workerThreads":2,"adopted":false,"readyMs":250}"#
        );
    }
}
