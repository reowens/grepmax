use super::*;

fn entry(v: Value) -> RawEntry {
    match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

#[test]
fn a_root_has_at_most_5_retries_and_1_timer() {
    let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let _guard = rt.enter();
    let mut r = Retries::default();
    let idle = || tokio::spawn(std::future::pending::<()>()).abort_handle();
    for attempt in 1..=MAX_RETRIES {
        assert!(r.admit("/a"), "attempt {attempt}");
        r.timers.insert("/a".into(), idle());
        assert!(!r.admit("/a"), "a second timer while 1 waits");
        // The timer fires: it leaves the map, the count stays.
        r.timers.remove("/a");
    }
    assert!(!r.admit("/a"), "a 6th retry");
    assert!(r.admit("/b"), "another root counts on its own");
    r.clear("/a");
    assert!(r.admit("/a"), "a clean sync clears the count");
    r.timers.insert("/a".into(), idle());
    r.clear_all();
    assert!(r.timers.is_empty() && r.counts.is_empty());
}

#[test]
fn startup_indexes_pending_and_error_roots_that_are_there_with_no_rebuild() {
    let base = std::env::var_os("TMPDIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("gmaxd-pending-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["p", "e", "i", "r", "s", "n", "held", "marked"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    std::fs::write(dir.join("marked/.gmax-private"), "").unwrap();
    let at = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let all = vec![
        entry(json!({"root": at("held"), "status": "registered"})),
        entry(json!({"root": at("marked"), "status": "pending"})),
        entry(json!({"root": at("p"), "status": "pending"})),
        entry(json!({"root": at("e"), "status": "error"})),
        entry(json!({"root": at("i"), "status": "indexed"})),
        entry(json!({"root": at("r"), "status": "pending", "rebuildId": "x"})),
        entry(json!({"root": at("s"), "status": "pending", "rebuildId": ""})),
        entry(json!({"root": at("n")})),
        entry(json!({"root": at("gone"), "status": "pending"})),
    ];
    assert_eq!(pending_roots(&all), vec![at("p"), at("e"), at("s")]);
    std::fs::write(dir.join("p/.gmax-private"), "").unwrap();
    assert!(pending_root(&all[2]).is_none());
    assert_eq!(pending_roots(&all), vec![at("e"), at("s")]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn shutdown_stops_every_run_and_waits_for_it() {
    // Closes this process's pending runs; no other test starts one.
    let run = Run::enter(Arc::new(AtomicBool::new(false)));
    let stop = run.stop.clone();
    let waiter = tokio::spawn(shutdown());
    for _ in 0..50 {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(stop.load(Ordering::SeqCst), "the run is told to stop");
    assert!(!waiter.is_finished(), "shutdown waits for the run");
    drop(run);
    tokio::time::timeout(Duration::from_secs(2), waiter).await.unwrap().unwrap();
}
