//! The scenario of `check/cli/admin/budget-golden.mts`, compared with
//! Node's answers in `golden.json`.

use super::*;
use crate::cli::out::json_stringify;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const ZPRINT: &str = "zone name size\ndata.kalloc.1024            1024          0K          0K          0           0        1000     0K      0   \n";
const PS: &str = "  501   100     1   100 Mon Dec  7 10:00:00 2026     /usr/local/bin/gmax
  501   200   100   200 Mon Dec  7 10:00:01 2026     /usr/bin/python3
  501   300     1   300 Mon Dec  7 10:00:02 2026     gmax-daemon
  501   400     1   400 Mon Dec  7 10:00:03 2026     /bin/zsh
    0   500   100   500 Mon Dec  7 10:00:04 2026     gmax-worker
  501   600   100   600 Mon Dec  7 10:00:05 2026     ps
";
const FOOTPRINT: &str = "gmax [100]: 64-bit    Footprint: 120 MB\npython3 [200]: 64-bit Footprint: 512 KB\ngmax-daemon [300]: 64-bit Footprint: 1.5 GB\n";

fn sampler(extra: &[(&str, &str)], free: Option<f64>) -> Sampler {
    let mut table: HashMap<String, String> = HashMap::from([
        ("zprint".into(), ZPRINT.into()),
        ("ps".into(), PS.into()),
        ("footprint".into(), FOOTPRINT.into()),
        ("vm.swapusage".into(), "total = 2048.00M  used = 1.25G  free = 798.00M  (encrypted)".into()),
        ("kern.memorystatus_vm_pressure_level".into(), "1\n".into()),
    ]);
    for (k, v) in extra {
        table.insert(k.to_string(), v.to_string());
    }
    let t = Rc::new(Cell::new(0.0));
    Sampler {
        platform: "darwin".into(),
        pid: 100,
        uid: 501,
        now: Box::new(|| 5000.0),
        monotonic: Box::new(move || {
            t.set(t.get() + 1.0);
            t.get()
        }),
        free_bytes: Box::new(move || free),
        process_alive: Box::new(|_| Ok(false)),
        run: Box::new(move |cmd, args, _| {
            let key = if cmd == "sysctl" { args[1].as_str() } else { cmd };
            table.get(key).cloned().ok_or(())
        }),
        sample_timeout_ms: 3000.0,
        kernel_probe_timeout_ms: 500.0,
        command_probe_timeout_ms: 500.0,
        footprint_probe_timeout_ms: 1500.0,
        retry_warning_pressure: false,
    }
}

/// `latched` keeps the diagnostics of the last latch, `Null` for none.
fn budget(root: &std::path::Path, sampler: Sampler, latched: Rc<RefCell<Option<Value>>>) -> Budget {
    Budget {
        root: root.to_path_buf(),
        platform: "darwin".into(),
        pid: 100,
        now: Box::new(|| 5000.0),
        sampler,
        signal: Box::new(|_| Err(libc::ESRCH)),
        quarantine: Box::new(|| None),
        latch: Box::new(move |_, diagnostics| {
            *latched.borrow_mut() = Some(diagnostics.cloned().unwrap_or(Value::Null));
            Ok(())
        }),
        allow_memory_warning: Box::new(|| false),
        budget_mb: None,
        sample_max_age_ms: 10_000.0,
        policy: Box::new(|| "strict"),
        critical_sample: Box::new(|| panic!("strict never samples critical pressure alone")),
        require_client_registration: false,
        process_start: Box::new(String::new),
    }
}

fn answer(r: Result<Option<Snapshot>, Refusal>) -> Value {
    match r {
        Ok(s) => s.map_or(Value::Null, |s| s.to_json()),
        Err(e) => json!(format!("ERR {}", e.message)),
    }
}

#[test]
fn sampler_and_budget_answer_as_node() {
    let golden: Value = serde_json::from_str(include_str!("golden.json")).unwrap();
    let base = || sampler(&[], Some(3.0 * 1_048_576.0));
    let mut out = serde_json::Map::new();
    out.insert("full".into(), base().sample(&[], &[]).to_json());
    out.insert("linux".into(), Sampler { platform: "linux".into(), ..base() }.sample(&[], &[]).to_json());
    out.insert("noFootprint".into(), sampler(&[("footprint", "gmax [100]: Footprint: 1 MB\n")], Some(3.0 * 1_048_576.0)).sample(&[], &[]).to_json());
    out.insert("warn".into(), sampler(&[("kern.memorystatus_vm_pressure_level", "2")], None).sample(&[], &[]).to_json());
    out.insert("badPs".into(), sampler(&[("ps", "garbage")], Some(3.0 * 1_048_576.0)).sample(&[999], &[]).to_json());

    let root = std::env::temp_dir().join(format!("gmaxd-budget-{}", uuid::Uuid::new_v4()));
    let latched = Rc::new(RefCell::new(None));
    let plain = || budget(&root, base(), latched.clone());
    out.insert("check".into(), answer(plain().check()));
    let mut held = plain().reserve(512.0, "prune-helper").unwrap();
    let ledger: Vec<Value> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
        .map(|e| {
            let mut v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap();
            v["nonce"] = json!("<n>");
            v
        })
        .collect();
    out.insert("ledger".into(), json!(ledger));
    out.insert("overBudget".into(), answer(plain().reserve(6000.0, "prune-helper").map(|_| None)));
    held.release().unwrap();
    let left = std::fs::read_dir(&root).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".json")).count();
    out.insert("afterRelease".into(), json!(left));
    let critical = budget(&root, sampler(&[("kern.memorystatus_vm_pressure_level", "4")], Some(3.0 * 1_048_576.0)), latched.clone()).check();
    if let Some(diagnostics) = latched.borrow().clone() {
        out.insert("latched".into(), json!("critical host pressure; heavy work refused"));
        out.insert("latchedDiagnostics".into(), diagnostics);
    }
    out.insert("critical".into(), answer(critical));
    let quarantined = Budget { quarantine: Box::new(|| Some("host safety stop: x".into())), ..plain() };
    out.insert("quarantined".into(), answer(quarantined.check()));
    out.insert("stale".into(), answer(Budget { now: Box::new(|| 99_999.0), ..plain() }.check()));
    std::fs::write(root.join("dead.json"), r#"{"version":1,"pid":777,"start":"s","nonce":"dead","mb":64,"kind":"k"}"#).unwrap();
    let reaped = plain().check();
    out.insert("reaped".into(), json!(reaped.is_ok() && root.join("dead.json").exists()));
    std::fs::write(root.join("bad.json"), "{}").unwrap();
    out.insert("badRecord".into(), answer(plain().check()));
    std::fs::remove_file(root.join("bad.json")).unwrap();
    std::fs::write(root.join("x.json.tmp"), "").unwrap();
    out.insert("tmp".into(), answer(plain().check()));
    std::fs::remove_file(root.join("x.json.tmp")).unwrap();
    let group_ps = format!("{PS}  501   210   200   200 Mon Dec  7 10:00:06 2026     /usr/bin/python3\n");
    let group_footprint = format!("{FOOTPRINT}python3 [210]: 64-bit Footprint: 900 MB\n");
    std::fs::write(
        root.join("group.json"),
        r#"{"version":1,"pid":200,"start":"Mon Dec 7 10:00:01 2026","nonce":"group","mb":1024,"kind":"embedding","groupPid":200}"#,
    )
    .unwrap();
    let grouped = budget(&root, sampler(&[("ps", &group_ps), ("footprint", &group_footprint)], Some(3.0 * 1_048_576.0)), latched.clone());
    out.insert("group".into(), answer(grouped.reserve(6000.0, "prune-helper").map(|_| None)));
    let _ = std::fs::remove_dir_all(&root);

    let ours = Value::Object(out);
    for (k, v) in golden.as_object().unwrap() {
        assert_eq!(json_stringify(&ours[k]), json_stringify(v), "{k}");
    }
    assert_eq!(ours.as_object().unwrap().keys().collect::<Vec<_>>(), golden.as_object().unwrap().keys().collect::<Vec<_>>());
}

#[test]
fn off_macos_the_budget_admits_nothing_and_reserves_nothing() {
    let root = std::env::temp_dir().join(format!("gmaxd-budget-{}", uuid::Uuid::new_v4()));
    let b = Budget { platform: "linux".into(), ..budget(&root, sampler(&[], None), Rc::new(RefCell::new(None))) };
    assert_eq!(b.check(), Ok(None));
    assert!(b.reserve(512.0, "x").is_ok());
    assert!(!root.exists());
    assert_eq!(b.reserve(0.0, "x").err().map(|e| e.message), Some("invalid resource reservation".into()));
}

#[test]
fn ps_rows_and_footprints_parse_as_node() {
    assert_eq!(parse_resource_processes("x", 1, 1, &[], &[]), Err("process inventory could not be parsed".into()));
    let ps = "  501   100     1   100 Mon Dec  7 10:00:00 2026     /bin/sh\n";
    assert_eq!(parse_resource_processes(ps, 501, 7, &[], &[]), Err("required process missing from inventory".into()));
    assert_eq!(parse_batch_footprints("p [1]: Footprint: 2 MB\np [1]: Footprint: 2 MB\n"), Err("invalid process footprint".into()));
    assert_eq!(parse_batch_footprints("p [1]: Footprint: 2 TB\n"), Err("invalid process footprint".into()));
    assert_eq!(parse_batch_footprints("noise\np [3]: Footprint: 2 GB\n"), Ok(vec![(3, 2048.0)]));
}
