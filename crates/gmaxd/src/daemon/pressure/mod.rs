//! Host pressure and heavy-operation admission, from `daemon.ts`:
//! `hostPressureDeniedReason`, `checkKernelZonePressure`,
//! `checkAggregateResources`, `assertHeavyOperationAdmission`,
//! `stopForSafety` and the startup checks of `start()`, with
//! `hostGuardPolicy` (`host-guard-policy.ts`), `daemonStartDeniedReason`
//! (`autostart.ts`) and `latchSafetyStop` (`safety-latch.ts`).
//!
//! Off macOS Node probes nothing: `hostPressureDeniedReason` and
//! `resourceBudget.check()` answer null, so admission refuses on a
//! quarantine or safety stop, on a paused or stopping daemon, and a
//! heartbeat, a search or a paused read that finds a new quarantine pauses
//! the daemon. On macOS the probes in [`probe`] run as Node runs them.
//!
//! On macOS `resourceBudget.check()` is the shared ledger in
//! `cli::admin::budget` (`resource-budget.ts`, `host-resource.ts`). A
//! safety stop's latch carries no `diagnostics` (`pressure-diagnostics.ts`).

pub mod probe;

use crate::daemon::commands::indexing::ops;
use probe::{Deps, KernelProbe, MemoryProbe, format_pressure_probe, format_zone_usage};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// `PATHS.sharedRoot`: `$HOME/.gmax`.
fn shared_root() -> PathBuf {
    PathBuf::from(crate::sys::host::home_dir()).join(".gmax")
}

/// `hostGuardPolicy()`: `GMAX_HOST_GUARD_POLICY`, else the shared
/// `config.json`'s `hostGuardPolicy`; anything but `critical-only` is strict.
pub fn host_guard_policy(env: Option<&str>, shared: &Path) -> &'static str {
    if let Some(v) = env {
        return if v == "critical-only" { "critical-only" } else { "strict" };
    }
    let config = std::fs::read_to_string(shared.join("config.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    match config {
        Some(c) if c["hostGuardPolicy"] == "critical-only" => "critical-only",
        _ => "strict",
    }
}

fn live_policy() -> &'static str {
    host_guard_policy(std::env::var("GMAX_HOST_GUARD_POLICY").ok().as_deref(), &shared_root())
}

/// `daemonStartDeniedReason()`: the shared safety stop, then a quarantine
/// other than the gemma2 profile. `storeMutationDeniedReason` makes the
/// same 2 checks in the same order and words only the second differently.
pub fn start_denied_reason() -> Option<String> {
    crate::meta::store_mutation_denied_reason()
        .map(|r| if r.starts_with("host safety stop: ") { r } else { "daemon startup is quarantined".into() })
}

/// What `hostPressureDeniedReason` answers when it denies.
#[derive(Debug, Clone, PartialEq)]
pub struct Pressure {
    pub reason: String,
    pub measured: bool,
    pub critical: bool,
}

fn denied(reason: String, measured: bool, critical: bool) -> Option<Pressure> {
    Some(Pressure { reason, measured, critical })
}

/// `hostPressureDeniedReason()`: unknown and warning readings pause, only a
/// known critical one stops. Memory is sampled before and after the kernel
/// zone, since the zone sample can take seconds.
pub fn host_pressure_denied_reason(
    darwin: bool,
    policy: &str,
    memory: &mut dyn FnMut() -> MemoryProbe,
    kernel: &mut dyn FnMut() -> KernelProbe,
) -> Option<Pressure> {
    if !darwin {
        return None;
    }
    let critical_memory = |m: &MemoryProbe| m.known().is_some_and(|r| r.pressure == "critical");
    let first = memory();
    if critical_memory(&first) {
        return denied(format!("critical OS memory pressure ({})", format_pressure_probe(&first)), true, true);
    }
    let zone = kernel();
    if let Some(usage) = zone.known().filter(|u| u.pressure == "critical") {
        let reason = format!("critical kernel pressure: {} ({})", format_zone_usage(usage), format_pressure_probe(&zone));
        return denied(reason, true, true);
    }
    let fresh = memory();
    if critical_memory(&fresh) {
        return denied(format!("critical OS memory pressure ({})", format_pressure_probe(&fresh)), true, true);
    }
    if policy == "critical-only" {
        return None;
    }
    for sample in [&first, &fresh] {
        match sample.known() {
            None => return denied(format!("OS memory pressure unavailable ({})", format_pressure_probe(sample)), false, false),
            Some(r) if r.pressure != "normal" => {
                return denied(format!("warn OS memory pressure ({})", format_pressure_probe(sample)), true, false);
            }
            Some(_) => {}
        }
    }
    match zone.known() {
        None => denied(format!("kernel pressure unavailable ({}); heavy work paused", format_pressure_probe(&zone)), false, false),
        Some(usage) if usage.pressure != "ok" => {
            denied(format!("warn kernel pressure: {} ({})", format_zone_usage(usage), format_pressure_probe(&zone)), true, false)
        }
        Some(_) => None,
    }
}

/// The daemon state and host readings admission depends on; [`Live`] is
/// the running daemon's.
pub trait Host {
    /// `shuttingDown || recycling`.
    fn stopping(&self) -> bool;
    fn paused_reason(&self) -> Option<String>;
    fn start_denied(&self) -> Option<String>;
    fn pressure(&self, action: &str) -> Option<Pressure>;
    /// `resourceBudget.check()`: the error's message and whether it is critical.
    fn aggregate(&self) -> Result<(), (String, bool)>;
    /// `pauseWork(reason)`.
    fn pause(&self, reason: &str);
    /// `stopForSafety(reason, true)`.
    fn stop_for_safety(&self, reason: &str);
    /// `latchSafetyStop(reason)` in the shared root.
    fn latch(&self, reason: &str) -> anyhow::Result<()>;
}

/// `checkKernelZonePressure(action)`: true when heavy work may go on. A
/// critical reading stops the daemon; a warning, an unknown reading or a new
/// quarantine pauses it.
pub fn check_kernel_zone_pressure_on(h: &dyn Host, action: &str) -> bool {
    if h.stopping() {
        return false;
    }
    let pressure = h.pressure(action);
    if let Some(p) = pressure.as_ref().filter(|p| p.critical) {
        h.stop_for_safety(&p.reason);
        return false;
    }
    if let Some(reason) = h.start_denied().or_else(|| pressure.map(|p| p.reason)) {
        h.pause(&reason);
        return false;
    }
    h.paused_reason().is_none()
}

/// `checkAggregateResources()`.
pub fn check_aggregate_resources_on(h: &dyn Host) -> bool {
    if h.stopping() || h.paused_reason().is_some() {
        return false;
    }
    match h.aggregate() {
        Ok(()) => true,
        Err((reason, true)) => {
            h.stop_for_safety(&reason);
            false
        }
        Err((reason, false)) => {
            h.pause(&reason);
            false
        }
    }
}

/// `assertHeavyOperationAdmission(name)`: the refusal's message.
pub fn assert_heavy_on(h: &dyn Host, name: &str) -> Result<(), String> {
    if let Some(denied) = h.start_denied() {
        return Err(format!("{name} refused: {denied}"));
    }
    if !check_kernel_zone_pressure_on(h, "operation") {
        let paused = h.paused_reason().map(|r| format!(": {r}")).unwrap_or_default();
        return Err(format!("{name} refused: host pressure is unsafe or unknown{paused}"));
    }
    if !check_aggregate_resources_on(h) {
        let reason = h.paused_reason().unwrap_or_else(|| "aggregate resources unavailable".into());
        return Err(format!("{name} refused: {reason}"));
    }
    if let Some(denied) = h.start_denied() {
        return Err(format!("{name} refused: {denied}"));
    }
    Ok(())
}

/// Set once the daemon is shutting down or stopping for safety.
static STOPPING: AtomicBool = AtomicBool::new(false);
type PauseHook = Box<dyn Fn(&str) + Send + Sync>;
static PAUSE_HOOK: OnceLock<PauseHook> = OnceLock::new();

/// The running daemon's pause transition (`service::pause`), set once at
/// startup; `pauseWork` calls it.
pub fn on_pause(hook: PauseHook) {
    let _ = PAUSE_HOOK.set(hook);
}

/// `shutdown()` has begun: admission refuses from now on.
pub fn begin_shutdown() {
    STOPPING.store(true, Ordering::SeqCst);
}

/// `shuttingDown || recycling`.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst) || crate::walk::watch::cli::SIGNALLED.load(Ordering::SeqCst)
}

/// The running daemon: its pause state, the live quarantine checks and, on
/// macOS, the live probes.
pub struct Live;

impl Host for Live {
    fn stopping(&self) -> bool {
        stopping()
    }

    fn paused_reason(&self) -> Option<String> {
        ops::paused_reason()
    }

    fn start_denied(&self) -> Option<String> {
        start_denied_reason()
    }

    fn pressure(&self, _action: &str) -> Option<Pressure> {
        let deps = Deps::live();
        host_pressure_denied_reason(
            deps.darwin,
            live_policy(),
            &mut || probe::probe_memory_pressure(&deps),
            &mut || probe::probe_kernel_zone_usage(&deps),
        )
    }

    fn aggregate(&self) -> Result<(), (String, bool)> {
        // Tests never read or write the user's own ledger.
        if cfg!(target_os = "macos") && !cfg!(test) {
            return crate::cli::admin::budget::Budget::daemon().check().map(|_| ()).map_err(|e| (e.message, e.critical));
        }
        Ok(())
    }

    fn pause(&self, reason: &str) {
        if ops::paused_reason().is_some() || stopping() {
            return;
        }
        match PAUSE_HOOK.get() {
            Some(hook) => hook(reason),
            None => {
                if ops::begin_pause(reason) {
                    eprintln!("[daemon] Heavy work paused; service stays available: {reason}");
                    ops::finish_pause();
                }
            }
        }
    }

    fn latch(&self, reason: &str) -> anyhow::Result<()> {
        latch_safety_stop(&shared_root(), reason)
    }

    fn stop_for_safety(&self, reason: &str) {
        if let Err(e) = self.latch(reason) {
            eprintln!("[daemon] Failed to persist safety stop; stopping anyway: {e:#}");
        }
        eprintln!(
            "[daemon] SAFETY STOP: {reason}. Containment stays in place across restart; review host health before resuming."
        );
        STOPPING.store(true, Ordering::SeqCst);
        crate::walk::watch::cli::SIGNALLED.store(true, Ordering::SeqCst);
    }
}

/// `checkKernelZonePressure(action)` on the running daemon.
pub fn check_kernel_zone_pressure(action: &str) -> bool {
    check_kernel_zone_pressure_on(&Live, action)
}

/// `assertHeavyOperationAdmission(name)` on the running daemon.
pub fn assert_heavy_operation_admission(name: &str) -> Result<(), String> {
    assert_heavy_on(&Live, name)
}

/// `runSharedOperation`'s `readOnly`: the read verbs that are not heavy,
/// `project-stats`, `unwatch` and `llm-stop` skip heavy admission.
pub fn is_read_only(name: &str) -> bool {
    (crate::verbs::VERB_NAMES.contains(&name) && !HEAVY_READ_VERBS.contains(&name))
        || ["project-stats", "unwatch", "llm-stop"].contains(&name)
}

/// `HEAVY_READ_VERBS`.
pub const HEAVY_READ_VERBS: [&str; 8] =
    ["graph.audit", "graph.dead", "graph.risk", "graph.subgraph", "graph.trace", "rows.project", "vector.similar", "vector.surprises"];

/// The active branch of `runSharedOperation`: heavy admission for anything
/// not read-only.
pub fn admit_active(name: &str) -> Result<(), String> {
    if is_read_only(name) { Ok(()) } else { assert_heavy_operation_admission(name) }
}

/// The paused-read gate's checks once a read holds it: closing before and
/// after a pressure check. False when the daemon is closing
/// (`OperationClosedError`).
pub fn paused_read_may_run() -> bool {
    if stopping() {
        return false;
    }
    check_kernel_zone_pressure("operation");
    !stopping()
}

/// `search`'s check before it picks its operation: an active daemon probes
/// (a new quarantine pauses it, so the search runs as a paused keyword
/// search) and a stopping one answers at once.
pub fn search_precheck() -> Option<Value> {
    if ops::paused_reason().is_none() {
        check_kernel_zone_pressure("pressure-check");
    }
    stopping().then(|| json!({"ok": false, "error": "daemon stopping for critical pressure"}))
}

/// The heartbeat's checks after the lease sweep: true when both admit and
/// the heartbeat's maintenance goes on.
pub fn heartbeat() -> bool {
    check_kernel_zone_pressure("heartbeat") && check_aggregate_resources_on(&Live)
}

/// `start({ readOnly })`'s checks before resources open: a critical
/// reading refuses startup (latching a safety stop first), and so does a
/// quarantine unless the start is read-only. A read-only start, a warning,
/// an unknown reading or an aggregate refusal starts paused, with the
/// reason returned: the quarantine's, the reading's, or
/// `read-only service requested`.
pub fn startup(read_only: bool) -> anyhow::Result<Option<String>> {
    startup_on(&Live, read_only)
}

fn startup_on(h: &dyn Host, read_only: bool) -> anyhow::Result<Option<String>> {
    let denied = h.start_denied();
    if let Some(denied) = denied.as_ref().filter(|_| !read_only) {
        anyhow::bail!("gmax: {denied}; preserving containment");
    }
    let pressure = h.pressure("startup");
    if let Some(p) = pressure.as_ref().filter(|p| p.critical) {
        h.latch(&p.reason)?;
        anyhow::bail!("gmax: {}; startup safety stop", p.reason);
    }
    eprintln!("[daemon] Host guard policy: {}", live_policy());
    if read_only || pressure.is_some() {
        return Ok(Some(denied.or(pressure.map(|p| p.reason)).unwrap_or_else(|| "read-only service requested".into())));
    }
    match h.aggregate() {
        Ok(()) => Ok(None),
        Err((reason, true)) => anyhow::bail!("{reason}"),
        Err((reason, false)) => Ok(Some(reason)),
    }
}

/// `reason.replace(/[\r\n\t]/g, " ").slice(0, 512)`.
fn clean_reason(reason: &str) -> String {
    let r = reason.replace(['\r', '\n', '\t'], " ");
    String::from_utf16_lossy(&r.encode_utf16().take(512).collect::<Vec<_>>())
}

/// `safetyStopReason(root) !== null`: present, unreadable or invalid.
fn latched(root: &Path) -> bool {
    match std::fs::symlink_metadata(root.join("safety-stop.json")) {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(_) => true,
    }
}

/// `latchSafetyStop(reason, root)`: an atomic, durable stop that never
/// replaces one already there.
pub fn latch_safety_stop(root: &Path, reason: &str) -> anyhow::Result<()> {
    latch_safety_stop_with(root, reason, None)
}

/// `latchSafetyStop(reason, root, diagnostics)`, the diagnostics already
/// sanitized.
pub fn latch_safety_stop_with(root: &Path, reason: &str, diagnostics: Option<&Value>) -> anyhow::Result<()> {
    use std::io::Write;
    use crate::sys::fs::{DirBuilderExt, OpenOptionsExt};
    if latched(root) {
        return Ok(());
    }
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(root)?;
    crate::sys::fs::set_mode(root, 0o700)?;
    let file = root.join("safety-stop.json");
    let temporary = root.join(format!(".safety-stop-{}.tmp", uuid::Uuid::new_v4()));
    let cleaned = clean_reason(reason);
    let mut record = json!({
        "schemaVersion": 1,
        "at": crate::maint::host::now_ms(),
        "reason": if cleaned.is_empty() { "host safety stop".to_string() } else { cleaned },
    });
    if let Some(d) = diagnostics {
        record["diagnostics"] = d.clone();
    }
    let result = (|| -> anyhow::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        f.write_all(format!("{}\n", crate::cli::out::json_stringify(&record)).as_bytes())?;
        f.sync_all()?;
        drop(f);
        match std::fs::hard_link(&temporary, &file) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        std::fs::File::open(root)?.sync_all()?;
        Ok(())
    })();
    let _ = std::fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests;
