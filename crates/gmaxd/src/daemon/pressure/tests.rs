//! Admission against a fake host. The expected strings are what Node's
//! `assertHeavyOperationAdmission("index-project")` threw for the same probe
//! outputs, with `process.platform` set to darwin and the probes' clocks
//! injected (`~/.local/state/gmax-handover/r6-3g/node-refusals.jsonl`).

use super::probe::{Deps, RunError, probe_kernel_zone_usage, probe_memory_pressure};
use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    stopping: Cell<bool>,
    paused: RefCell<Option<String>>,
    denied: RefCell<Option<String>>,
    pressure: RefCell<Option<Pressure>>,
    aggregate: RefCell<Option<(String, bool)>>,
    latched: RefCell<Vec<String>>,
}

impl Host for Fake {
    fn stopping(&self) -> bool {
        self.stopping.get()
    }
    fn paused_reason(&self) -> Option<String> {
        self.paused.borrow().clone()
    }
    fn start_denied(&self) -> Option<String> {
        self.denied.borrow().clone()
    }
    fn pressure(&self, _action: &str) -> Option<Pressure> {
        self.pressure.borrow().clone()
    }
    fn aggregate(&self) -> Result<(), (String, bool)> {
        self.aggregate.borrow().clone().map_or(Ok(()), Err)
    }
    fn pause(&self, reason: &str) {
        if self.paused.borrow().is_none() && !self.stopping.get() {
            *self.paused.borrow_mut() = Some(reason.to_string());
        }
    }
    fn stop_for_safety(&self, reason: &str) {
        let _ = self.latch(reason);
        self.stopping.set(true);
    }
    fn latch(&self, reason: &str) -> anyhow::Result<()> {
        self.latched.borrow_mut().push(reason.to_string());
        Ok(())
    }
}

/// The darwin probes on scripted outputs: `sysctl` answers each string in
/// turn ("1" once they run out), `zprint` answers `zone`; both clocks as
/// Node's recording injected them.
fn scripted(policy: &str, sysctl: &[Result<&str, RunError>], zone: Result<String, RunError>) -> Option<Pressure> {
    let t = Cell::new(0.0);
    let wall = || 1_765_300_000_000.0 + t.get();
    let mono = || {
        t.set(t.get() + 1.25);
        t.get()
    };
    let answers = RefCell::new(sysctl.iter().cloned().map(|r| r.map(str::to_string)).collect::<std::collections::VecDeque<_>>());
    let run = |command: &str, _: &[&str], _: u64| -> Result<String, RunError> {
        if command == "zprint" { zone.clone() } else { answers.borrow_mut().pop_front().unwrap_or(Ok("1\n".into())) }
    };
    let deps = Deps { darwin: true, wall_now: &wall, monotonic_now: &mono, run: &run };
    host_pressure_denied_reason(true, policy, &mut || probe_memory_pressure(&deps), &mut || probe_kernel_zone_usage(&deps))
}

fn zone(elements: u64) -> Result<String, RunError> {
    Ok(format!(
        "zone name size\ndata.kalloc.1024            1024          0K          0K          0           0        {elements}     0K      0   \n"
    ))
}

const MIB: u64 = 1024 * 1024;

/// What `assertHeavyOperationAdmission("index-project")` answers on a fake
/// host given that pressure, and the fake's state after.
fn admit(f: &Fake, p: Option<Pressure>) -> (Option<String>, Option<String>, Vec<String>, bool) {
    *f.pressure.borrow_mut() = p;
    let refusal = assert_heavy_on(f, "index-project").err();
    (refusal, f.paused_reason(), f.latched.borrow().clone(), f.stopping())
}

#[test]
fn a_forced_warning_refuses_and_pauses_with_node_text() {
    let reason = r#"warn OS memory pressure ({"status":"known","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":2})"#;
    let (refusal, paused, latched, stopping) = admit(&Fake::default(), scripted("strict", &[Ok("2\n")], zone(1000)));
    assert_eq!(refusal.unwrap(), format!("index-project refused: host pressure is unsafe or unknown: {reason}"));
    assert_eq!(paused.as_deref(), Some(reason));
    assert!(latched.is_empty() && !stopping);
    let final_warn = scripted("strict", &[Ok("1\n"), Ok("2\n")], zone(1000)).unwrap();
    assert_eq!(final_warn.reason, reason.replace("1765300000000", "1765300000005"));
}

#[test]
fn unknown_readings_pause_with_node_text() {
    let parse = scripted("strict", &[Ok("7\n")], zone(1000)).unwrap();
    assert_eq!(
        parse.reason,
        r#"OS memory pressure unavailable ({"status":"unknown","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":2,"reason":"parse","errorCode":null,"exitCode":null,"signal":null})"#
    );
    assert!(!parse.measured && !parse.critical);
    let timeout = RunError { code: Some("ETIMEDOUT".into()), signal: Some("SIGTERM".into()), ..Default::default() };
    let timeout = scripted("strict", &[Err(timeout)], zone(1000)).unwrap();
    assert_eq!(
        timeout.reason,
        r#"OS memory pressure unavailable ({"status":"unknown","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":0,"reason":"timeout","errorCode":"ETIMEDOUT","exitCode":null,"signal":"SIGTERM"})"#
    );
    let kernel = scripted("strict", &[], Ok("nothing\n".into())).unwrap();
    let (refusal, ..) = admit(&Fake::default(), Some(kernel));
    assert_eq!(
        refusal.unwrap(),
        r#"index-project refused: host pressure is unsafe or unknown: kernel pressure unavailable ({"status":"unknown","sampledAtMs":1765300000002.5,"durationMs":1.25,"outputBytes":8,"reason":"parse","errorCode":null,"exitCode":null,"signal":null}); heavy work paused"#
    );
    let warn = scripted("strict", &[], zone(5 * MIB + 12345)).unwrap();
    assert_eq!(
        warn.reason,
        r#"warn kernel pressure: data.kalloc.1024 at 5.01GiB (5,255,225 elements) ({"status":"known","sampledAtMs":1765300000002.5,"durationMs":1.25,"outputBytes":127})"#
    );
}

#[test]
fn critical_readings_latch_and_stop_with_node_text() {
    let (refusal, paused, latched, stopping) = admit(&Fake::default(), scripted("strict", &[Ok("4\n")], zone(1000)));
    assert_eq!(refusal.as_deref(), Some("index-project refused: host pressure is unsafe or unknown"));
    assert_eq!(paused, None);
    assert!(stopping);
    assert_eq!(
        latched,
        [r#"critical OS memory pressure ({"status":"known","sampledAtMs":1765300000000,"durationMs":1.25,"outputBytes":2})"#]
    );
    let kernel = scripted("strict", &[], zone(9 * MIB + 1)).unwrap();
    assert_eq!(
        kernel.reason,
        r#"critical kernel pressure: data.kalloc.1024 at 9.00GiB (9,437,185 elements) ({"status":"known","sampledAtMs":1765300000002.5,"durationMs":1.25,"outputBytes":127})"#
    );
    let late = scripted("strict", &[Ok("1\n"), Ok("4\n")], zone(1000)).unwrap();
    assert!(late.critical && late.reason.contains("1765300000005"));
    // critical-only keeps the critical kernel stop while OS memory warns,
    // and admits a warning with an unreadable zone.
    let kept = scripted("critical-only", &[Ok("2\n"), Ok("2\n")], zone(9 * MIB)).unwrap();
    assert!(kept.critical && kept.reason.contains("(9,437,184 elements)"));
    assert_eq!(scripted("critical-only", &[Ok("2\n"), Ok("2\n")], Ok("bad".into())), None);
}

#[test]
fn quarantine_aggregate_and_stopping_refusals() {
    let f = Fake::default();
    *f.denied.borrow_mut() = Some("daemon startup is quarantined".into());
    assert_eq!(admit(&f, None).0.as_deref(), Some("index-project refused: daemon startup is quarantined"));
    assert_eq!(f.paused_reason(), None);
    let f = Fake::default();
    *f.aggregate.borrow_mut() = Some(("warning host pressure; heavy work paused".into(), false));
    let (refusal, paused, ..) = admit(&f, None);
    assert_eq!(refusal.as_deref(), Some("index-project refused: warning host pressure; heavy work paused"));
    assert_eq!(paused.as_deref(), Some("warning host pressure; heavy work paused"));
    let f = Fake::default();
    *f.aggregate.borrow_mut() = Some(("critical host pressure; heavy work refused".into(), true));
    let (refusal, _, latched, stopping) = admit(&f, None);
    assert_eq!(refusal.as_deref(), Some("index-project refused: aggregate resources unavailable"));
    assert_eq!(latched, ["critical host pressure; heavy work refused"]);
    assert!(stopping);
    let f = Fake::default();
    f.stopping.set(true);
    assert_eq!(admit(&f, None).0.as_deref(), Some("index-project refused: host pressure is unsafe or unknown"));
    let f = Fake::default();
    *f.paused.borrow_mut() = Some("operator".into());
    assert_eq!(admit(&f, None).0.as_deref(), Some("index-project refused: host pressure is unsafe or unknown: operator"));
}

#[test]
fn a_new_quarantine_pauses_the_heartbeat() {
    let f = Fake::default();
    *f.denied.borrow_mut() = Some("new user quarantine".into());
    assert!(!check_kernel_zone_pressure_on(&f, "heartbeat"));
    assert_eq!(f.paused_reason().as_deref(), Some("new user quarantine"));
    assert!(f.latched.borrow().is_empty());
}

#[test]
fn off_macos_nothing_is_probed() {
    let mut called = false;
    let none = host_pressure_denied_reason(
        false,
        "strict",
        &mut || {
            called = true;
            unreachable!()
        },
        &mut || unreachable!(),
    );
    assert_eq!(none, None);
    assert!(!called);
    if !cfg!(target_os = "macos") {
        assert_eq!(Live.pressure("operation"), None);
        assert_eq!(Live.aggregate(), Ok(()));
    }
}

#[test]
fn startup_refuses_a_quarantine_and_a_critical_reading() {
    let f = Fake::default();
    *f.denied.borrow_mut() = Some("host safety stop: x".into());
    assert_eq!(startup_on(&f, false).unwrap_err().to_string(), "gmax: host safety stop: x; preserving containment");
    let f = Fake::default();
    *f.pressure.borrow_mut() = Some(Pressure { reason: "critical r".into(), measured: true, critical: true });
    assert_eq!(startup_on(&f, false).unwrap_err().to_string(), "gmax: critical r; startup safety stop");
    assert_eq!(*f.latched.borrow(), ["critical r"]);
    let f = Fake::default();
    *f.pressure.borrow_mut() = Some(Pressure { reason: "warn r".into(), measured: true, critical: false });
    assert_eq!(startup_on(&f, false).unwrap().as_deref(), Some("warn r"));
    assert_eq!(startup_on(&Fake::default(), false).unwrap(), None);
}

#[test]
fn a_read_only_start_runs_paused_under_a_quarantine_but_not_a_critical_reading() {
    assert_eq!(startup_on(&Fake::default(), true).unwrap().as_deref(), Some("read-only service requested"));
    let f = Fake::default();
    *f.denied.borrow_mut() = Some("daemon startup is quarantined".into());
    assert_eq!(startup_on(&f, true).unwrap().as_deref(), Some("daemon startup is quarantined"));
    *f.pressure.borrow_mut() = Some(Pressure { reason: "warn r".into(), measured: true, critical: false });
    assert_eq!(startup_on(&f, true).unwrap().as_deref(), Some("daemon startup is quarantined"));
    let f = Fake::default();
    *f.pressure.borrow_mut() = Some(Pressure { reason: "warn r".into(), measured: true, critical: false });
    assert_eq!(startup_on(&f, true).unwrap().as_deref(), Some("warn r"));
    *f.pressure.borrow_mut() = Some(Pressure { reason: "critical r".into(), measured: true, critical: true });
    assert_eq!(startup_on(&f, true).unwrap_err().to_string(), "gmax: critical r; startup safety stop");
}

#[test]
fn read_only_operations_skip_heavy_admission() {
    for name in ["graph.resolve", "rows.locate", "project-stats", "unwatch", "llm-stop"] {
        assert!(is_read_only(name), "{name}");
    }
    for name in ["graph.audit", "rows.project", "vector.similar", "search", "keyword-search", "index-project", "watch", "review"] {
        assert!(!is_read_only(name), "{name}");
    }
}

#[test]
fn the_latch_is_atomic_and_keeps_the_first_cause() {
    let dir = std::env::temp_dir().join(format!("gmaxd-latch-{}", uuid::Uuid::new_v4()));
    latch_safety_stop(&dir, "first\tcause").unwrap();
    latch_safety_stop(&dir, "second").unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("safety-stop.json")).unwrap()).unwrap();
    assert_eq!(v["reason"], "first cause");
    assert_eq!(v["schemaVersion"], 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_policy_reads_the_env_then_the_shared_config() {
    let dir = std::env::temp_dir().join(format!("gmaxd-policy-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(host_guard_policy(None, &dir), "strict");
    std::fs::write(dir.join("config.json"), r#"{"hostGuardPolicy":"critical-only"}"#).unwrap();
    assert_eq!(host_guard_policy(None, &dir), "critical-only");
    assert_eq!(host_guard_policy(Some("other"), &dir), "strict");
    assert_eq!(host_guard_policy(Some("critical-only"), Path::new("/nonexistent")), "critical-only");
    std::fs::remove_dir_all(&dir).unwrap();
}
