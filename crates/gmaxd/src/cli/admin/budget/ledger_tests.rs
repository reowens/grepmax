//! The darwin cases of `tests/resource-budget.test.ts` the daemon's budget
//! adds to the recovery one: the critical-only policy, an adopted pid,
//! moving a reservation to a child, reaping, and MCP clients that must
//! reconnect. Node's `snapshot()` fixture is a `ps` and `footprint` table
//! here, so the sampler parses it as it parses the Mac's output.

use super::*;
use std::cell::RefCell;
use std::rc::Rc;

/// One row of Node's `snapshot().processes`: pid, parent, group, start,
/// command name and footprint in MB.
#[derive(Clone)]
struct Row(i64, i64, i64, &'static str, &'static str, f64);

/// Node's `start` labels as `ps -o lstart=` dates.
fn lstart(label: &str) -> String {
    let second = ["parent", "client", "child", "launcher", "reused"].iter().position(|l| *l == label).unwrap();
    format!("Mon Dec  7 10:00:{second:02} 2026")
}

/// What the sampler's commands answer; tests change it between calls as
/// Node's tests change `s`.
struct Host {
    rows: Vec<Row>,
    pressure: &'static str,
    /// A quarantine that lands while `ps` runs (Node's slow probes).
    stop_on_sample: bool,
    stopped: bool,
}

type Shared = Rc<RefCell<Host>>;

fn fresh() -> Host {
    Host {
        rows: vec![Row(10, 1, 10, "parent", "gmax-daemon", 100.0), Row(20, 1, 20, "client", "gmax", 100.0)],
        pressure: "1",
        stop_on_sample: false,
        stopped: false,
    }
}

fn snapshot() -> Shared {
    Rc::new(RefCell::new(fresh()))
}

fn sampler(host: &Shared, pid: i64) -> Sampler {
    let host = host.clone();
    Sampler {
        platform: "darwin".into(),
        pid,
        uid: 501,
        now: Box::new(|| 1000.0),
        monotonic: Box::new(|| 0.0),
        free_bytes: Box::new(|| Some(4096.0 * 1_048_576.0)),
        process_alive: Box::new(|_| Ok(false)),
        run: Box::new(move |cmd, args, _| {
            let mut h = host.borrow_mut();
            if cmd == "ps" && h.stop_on_sample {
                h.stopped = true;
            }
            Ok(match (cmd, args.get(1).map(String::as_str)) {
                ("zprint", _) => "data.kalloc.1024 1024 0K 0K 0 0 1024 0K 0\n".to_string(),
                ("sysctl", Some("vm.swapusage")) => "total = 0.00M  used = 0.00M  free = 0.00M".to_string(),
                ("sysctl", _) => format!("{}\n", h.pressure),
                ("ps", _) => {
                    h.rows.iter().map(|r| format!("  501 {} {} {} {} {}\n", r.0, r.1, r.2, lstart(r.3), r.4)).collect()
                }
                ("footprint", _) => h.rows.iter().map(|r| format!("{} [{}]: 64-bit Footprint: {} MB\n", r.4, r.0, r.5)).collect(),
                _ => return Err(()),
            })
        }),
        sample_timeout_ms: 3000.0,
        kernel_probe_timeout_ms: 500.0,
        command_probe_timeout_ms: 500.0,
        footprint_probe_timeout_ms: 1500.0,
        retry_warning_pressure: false,
    }
}

/// `kill(pid, 0)`'s calls and the errno it answers (`None` succeeds).
#[derive(Default)]
struct Signal {
    calls: Vec<i64>,
    errno: Option<i32>,
}

struct Fixture {
    root: PathBuf,
    host: Shared,
    signal: Rc<RefCell<Signal>>,
    latched: Rc<RefCell<Vec<String>>>,
    latch_fails: bool,
    budget_mb: Option<&'static str>,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            root: std::env::temp_dir().join(format!("gmaxd-ledger-{}", uuid::Uuid::new_v4())),
            host: snapshot(),
            signal: Rc::default(),
            latched: Rc::default(),
            latch_fails: false,
            budget_mb: None,
        }
    }

    /// Node's `make(pid)` with the strict policy.
    fn make(&self, pid: i64) -> Budget {
        let signal = self.signal.clone();
        let latched = self.latched.clone();
        let fails = self.latch_fails;
        let host = self.host.clone();
        Budget {
            root: self.root.clone(),
            platform: "darwin".into(),
            pid,
            now: Box::new(|| 1000.0),
            sampler: sampler(&self.host, pid),
            signal: Box::new(move |pid| {
                let mut s = signal.borrow_mut();
                s.calls.push(pid);
                s.errno.map_or(Ok(()), Err)
            }),
            quarantine: Box::new(move || host.borrow().stopped.then(|| "concurrent stop".to_string())),
            latch: Box::new(move |reason| {
                latched.borrow_mut().push(reason.to_string());
                if fails { Err(anyhow::anyhow!("unwritable")) } else { Ok(()) }
            }),
            allow_memory_warning: Box::new(|| false),
            budget_mb: self.budget_mb.map(str::to_string),
            sample_max_age_ms: 5000.0,
            policy: Box::new(|| "strict"),
            critical_sample: Box::new(|| panic!("the strict policy never samples critical pressure alone")),
            require_client_registration: true,
        }
    }

    /// `make(pid, { policy: () => "critical-only", criticalSample })`, the
    /// sample being the fixture's pressure with no processes.
    fn critical_only(&self, pid: i64, samples: Rc<RefCell<usize>>) -> Budget {
        let host = self.host.clone();
        Budget {
            policy: Box::new(|| "critical-only"),
            critical_sample: Box::new(move || {
                *samples.borrow_mut() += 1;
                let level = host.borrow().pressure;
                let reading = |pressure, level| MemoryProbe {
                    sampled_at_ms: 0.0,
                    duration_ms: 0.0,
                    output_bytes: 0,
                    status: crate::daemon::pressure::probe::Status::Known(crate::daemon::pressure::probe::MemoryReading { pressure, level }),
                };
                let memory = match level {
                    "4" => reading("critical", 4),
                    "2" => reading("warn", 2),
                    _ => reading("normal", 1),
                };
                let kernel = KernelProbe {
                    sampled_at_ms: 0.0,
                    duration_ms: 0.0,
                    output_bytes: 0,
                    status: crate::daemon::pressure::probe::Status::Unsupported,
                };
                critical_pressure_snapshot("darwin", &|| 1000.0, &mut || memory.clone(), &mut || kernel.clone())
            }),
            ..self.make(pid)
        }
    }

    fn records(&self) -> Vec<Value> {
        let Ok(dir) = std::fs::read_dir(&self.root) else { return vec![] };
        dir.filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
            .map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn message<T>(r: Result<T, Refusal>) -> String {
    r.err().map(|e| e.message).unwrap_or_default()
}

#[test]
fn critical_only_never_clears_an_existing_stop_and_verifies_adopted_pid_liveness() {
    let f = Fixture::new();
    let samples = Rc::new(RefCell::new(0));
    assert!(f.critical_only(10, samples.clone()).check_pid(Some(Some(123))).is_ok());
    assert_eq!(f.signal.borrow().calls, [123]);
    let stopped = Budget { quarantine: Box::new(|| Some("critical stop".into())), ..f.critical_only(10, samples) };
    assert_eq!(message(stopped.check()), "heavy work refused: critical stop");
    assert!(f.records().is_empty() && !f.root.exists());
}

#[test]
fn critical_only_refuses_a_dead_adopted_pid_with_the_kill_error() {
    let f = Fixture::new();
    f.signal.borrow_mut().errno = Some(libc::ESRCH);
    let refusal = f.critical_only(10, Rc::default()).check_pid(Some(Some(123))).unwrap_err();
    assert_eq!((refusal.message.as_str(), refusal.admission), ("kill ESRCH", false));
}

#[test]
fn an_adopted_process_must_have_a_pid_and_be_measured() {
    let f = Fixture::new();
    assert_eq!(message(f.make(10).check_pid(Some(None))), "adopted model process identity unavailable; heavy work paused");
    assert_eq!(message(f.make(10).check_pid(Some(Some(0)))), "adopted model process identity unavailable; heavy work paused");
    assert_eq!(message(f.make(10).check_pid(Some(Some(77)))), "adopted model process missing; heavy work paused");
    assert!(f.make(10).check_pid(Some(Some(20))).is_ok());
}

#[test]
fn counts_another_sessions_pending_reservation_before_it_has_allocated_native_memory() {
    let mut f = Fixture::new();
    f.budget_mb = Some("2048");
    let mut first = f.make(10).reserve(1536.0, "worker").unwrap();
    assert!(message(f.make(20).reserve(512.0, "other-store")).contains("budget exceeded"));
    assert_eq!(f.records().len(), 1);
    first.release().unwrap();
    assert!(f.make(20).reserve(512.0, "other-store").is_ok());
}

#[test]
fn does_not_make_a_child_free_when_its_parent_already_has_a_large_footprint() {
    let mut f = Fixture::new();
    f.budget_mb = Some("2048");
    f.host.borrow_mut().rows[0].5 = 1800.0;
    assert!(message(f.make(10).reserve(512.0, "worker")).contains("budget exceeded"));
}

#[test]
fn does_not_double_count_reserved_native_allocations_as_they_become_resident() {
    let mut f = Fixture::new();
    f.budget_mb = Some("2048");
    f.make(10).reserve(1024.0, "native-store").unwrap();
    f.host.borrow_mut().rows[0].5 = 1100.0;
    assert!(f.make(10).reserve(512.0, "second-store").is_ok());
    assert!(message(f.make(10).reserve(512.0, "third-store")).contains("budget exceeded"));
}

#[test]
fn checks_quarantine_again_after_slow_probes() {
    let f = Fixture::new();
    f.host.borrow_mut().stop_on_sample = true;
    assert!(message(f.make(10).reserve(512.0, "worker")).contains("concurrent stop"));
    assert!(f.records().is_empty());
}

#[test]
fn fails_closed_on_lock_contention() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.root.join("admission.lock")).unwrap();
    assert_eq!(message(f.make(10).reserve(512.0, "worker")), "resource admission busy or unavailable; retry later");
    assert_eq!(message(f.make(10).check()), "resource admission busy or unavailable; retry later");
}

#[test]
fn transfers_child_reservations_and_preserves_them_after_parent_exit() {
    let f = Fixture::new();
    let mut reservation = f.make(10).reserve(1536.0, "worker").unwrap();
    f.host.borrow_mut().rows.push(Row(30, 10, 30, "child", "gmax-worker", 100.0));
    reservation.attach(&f.make(10), 30, false).unwrap();
    let record = &f.records()[0];
    assert_eq!((record["pid"].as_i64(), record["mb"].as_f64()), (Some(30), Some(1536.0)));
    let keys: Vec<&str> = record.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["version", "pid", "start", "nonce", "mb", "kind", "unverified"]);
    {
        let mut h = f.host.borrow_mut();
        h.rows.retain(|r| r.0 != 10);
        h.rows.iter_mut().find(|r| r.0 == 30).unwrap().1 = 1;
    }
    assert!(f.make(20).check().is_ok());
    assert_eq!(f.records().len(), 1);
    reservation.release().unwrap();
    assert!(f.records().is_empty());
}

#[test]
fn retains_a_dead_launchers_charge_while_its_process_group_remains_alive() {
    let f = Fixture::new();
    let mut reservation = f.make(10).reserve(1024.0, "embedding").unwrap();
    f.host.borrow_mut().rows.push(Row(30, 10, 30, "launcher", "uv", 100.0));
    reservation.attach(&f.make(10), 30, true).unwrap();
    let keys: Vec<String> = f.records()[0].as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["version", "pid", "start", "nonce", "mb", "kind", "unverified", "groupPid"]);
    f.host.borrow_mut().rows.retain(|r| r.0 != 30);
    assert!(message(f.make(10).check()).contains("owner missing"));
    assert!(f.signal.borrow().calls.contains(&-30));
    assert_eq!(f.records().len(), 1);
    f.signal.borrow_mut().errno = Some(libc::ESRCH);
    assert!(f.make(10).check().is_ok());
    assert!(f.records().is_empty());
}

#[test]
fn retains_an_uncertain_fork_across_parent_death_until_the_child_is_confirmed_dead() {
    let f = Fixture::new();
    let mut reservation = f.make(10).reserve(1024.0, "embedding").unwrap();
    assert!(message(reservation.attach(&f.make(10), 30, true)).contains("identity unavailable"));
    f.host.borrow_mut().rows.retain(|r| r.0 != 10);
    assert!(message(f.make(20).check()).contains("unverified launched process"));
    assert_eq!(f.records().len(), 1);
    f.signal.borrow_mut().errno = Some(libc::ESRCH);
    assert!(f.make(20).check().is_ok());
    assert!(f.records().is_empty());
}

#[test]
fn reaps_only_verified_dead_or_reused_owners_and_unknown_liveness_stays_refused() {
    let f = Fixture::new();
    f.make(10).reserve(512.0, "native-store").unwrap();
    f.host.borrow_mut().rows.retain(|r| r.0 != 10);
    f.signal.borrow_mut().errno = Some(libc::EPERM);
    assert!(message(f.make(20).check()).contains("owner missing"));
    assert_eq!(f.records().len(), 1);
    f.signal.borrow_mut().errno = Some(libc::ESRCH);
    assert!(f.make(20).check().is_ok());
    assert!(f.records().is_empty());
    *f.host.borrow_mut() = fresh();
    f.make(10).reserve(512.0, "native-store").unwrap();
    f.host.borrow_mut().rows[0].3 = "reused";
    assert!(f.make(20).check().is_ok());
    assert!(f.records().is_empty());
}

#[test]
fn pauses_on_warn_or_unknown_without_creating_a_persistent_stop() {
    for level in ["2", "9"] {
        let f = Fixture::new();
        f.host.borrow_mut().pressure = level;
        assert!(message(f.make(10).reserve(512.0, "worker")).contains("paused"));
        assert!(f.latched.borrow().is_empty());
        assert!(f.records().is_empty());
    }
}

#[test]
fn critical_only_reserve_latches_from_one_sample_and_records_nothing() {
    let f = Fixture::new();
    f.host.borrow_mut().pressure = "4";
    let samples = Rc::new(RefCell::new(0));
    let refusal = f.critical_only(10, samples.clone()).reserve(1536.0, "worker").unwrap_err();
    assert!(refusal.critical && refusal.message.contains("critical"));
    assert_eq!(*samples.borrow(), 1);
    assert_eq!(*f.latched.borrow(), ["critical host pressure; heavy work refused"]);
    assert!(f.records().is_empty());
}

#[test]
fn retains_the_critical_classification_when_latch_persistence_fails() {
    let mut f = Fixture::new();
    f.latch_fails = true;
    f.host.borrow_mut().pressure = "4";
    let refusal = f.make(10).reserve(512.0, "worker").unwrap_err();
    assert!(refusal.critical);
    assert!(refusal.message.contains("persistence failed"));
}

#[test]
fn requires_old_mcp_clients_to_reconnect() {
    let f = Fixture::new();
    f.host.borrow_mut().rows[1].4 = "gmax-mcp";
    assert!(message(f.make(10).reserve(512.0, "worker")).contains("need to reconnect"));
    assert_eq!(message(f.make(10).reserve(512.0, "worker")), "1 MCP client(s) need to reconnect after upgrading; heavy work paused");
    // `registerClient()`'s record, as a Node MCP writes it.
    // `ps` pads the day; the parsed `start` has single spaces.
    let start = lstart("client").split_whitespace().collect::<Vec<_>>().join(" ");
    std::fs::write(
        f.root.join("c.json"),
        format!(r#"{{"version":1,"pid":20,"start":"{start}","nonce":"c","mb":128,"kind":"client"}}"#),
    )
    .unwrap();
    assert!(f.make(10).reserve(512.0, "worker").is_ok());
    let recovery = Budget { require_client_registration: false, ..f.make(10) };
    std::fs::remove_file(f.root.join("c.json")).unwrap();
    assert!(recovery.check().is_ok());
}

#[test]
fn critical_only_snapshot_takes_a_critical_first_reading_and_the_fresh_one_otherwise() {
    let reading = |pressure, level| MemoryProbe {
        sampled_at_ms: 0.0,
        duration_ms: 0.0,
        output_bytes: 0,
        status: crate::daemon::pressure::probe::Status::Known(crate::daemon::pressure::probe::MemoryReading { pressure, level }),
    };
    let unknown = KernelProbe {
        sampled_at_ms: 0.0,
        duration_ms: 0.0,
        output_bytes: 0,
        status: crate::daemon::pressure::probe::Status::Unknown { reason: "timeout", error_code: None, exit_code: None, signal: None },
    };
    let mut seq = vec![reading("normal", 1), reading("critical", 4)];
    let s = critical_pressure_snapshot("darwin", &|| 7.0, &mut || seq.pop().unwrap(), &mut || unknown.clone());
    assert_eq!((s.memory_pressure, s.kernel_pressure, s.kernel_bytes), ("critical", "unknown", None));
    assert_eq!(s.incomplete_reasons, ["aggregate admission disabled by explicit critical-only policy"]);
    let mut seq = vec![reading("warn", 2), reading("normal", 1)];
    let s = critical_pressure_snapshot("darwin", &|| 7.0, &mut || seq.pop().unwrap(), &mut || unknown.clone());
    assert_eq!(s.memory_pressure, "warn");
}
