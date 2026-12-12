use super::probe::{Errno, ProbeDeps, ProbeResult, probe_owner};
use super::*;
use std::os::unix::fs::PermissionsExt;

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gmaxd-lease-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    dir.join("lancedb")
}

/// A probe that answers from a table of pid to result; pids not listed are
/// alive with the start time "start-<pid>".
fn table_probe(dead: &[f64], reused: &[f64], unknown: &[f64]) -> Arc<ProbeDeps> {
    let (dead, reused, unknown) = (dead.to_vec(), reused.to_vec(), unknown.to_vec());
    let dead2 = dead.clone();
    Arc::new(ProbeDeps {
        signal: Box::new(move |pid| {
            if dead.contains(&pid) {
                Err(Errno::Esrch)
            } else if unknown.contains(&pid) {
                Err(Errno::Other)
            } else {
                Ok(())
            }
        }),
        process_start_of: Box::new(move |pid| {
            if dead2.contains(&pid) {
                None
            } else if reused.contains(&pid) {
                Some(format!("other-{pid}"))
            } else {
                Some(format!("start-{pid}"))
            }
        }),
    })
}

fn opts(store: &Path, pid: f64, probe: &Arc<ProbeDeps>) -> Options {
    let mut o = Options::new(store);
    o.pid = Some(pid);
    o.process_start = Some(format!("start-{pid}"));
    o.timeout_ms = 200;
    o.poll_ms = 10;
    o.role = Some("test".into());
    o.probe = Some(probe.clone());
    o
}

fn timeout_of(e: anyhow::Error) -> TimeoutError {
    e.downcast::<TimeoutError>().expect("a timeout")
}

#[test]
fn layout_is_beside_the_resolved_store() {
    let p = lease_paths(Path::new("/a/b/lancedb/"));
    assert_eq!(p.root, PathBuf::from("/a/b/lancedb.lease"));
    assert_eq!(p.readers_dir, PathBuf::from("/a/b/lancedb.lease/readers"));
    assert_eq!(p.intent_owner_file, PathBuf::from("/a/b/lancedb.lease/exclusive-intent/owner.json"));
    assert_eq!(lock::lock_path(&p.root), PathBuf::from("/a/b/lancedb.lease.lock"));
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(lease_paths(Path::new("x/../y")).root, cwd.join("y.lease"));
}

#[test]
fn owner_json_matches_json_stringify() {
    let owner = Owner {
        pid: 42.0,
        process_start: "Tue Dec  9 10:00:00 2026".into(),
        nonce: "n-1".into(),
        role: "gmax".into(),
        acquired_at: 1765300000123.0,
        active_helper: Some(Helper { pid: 43.0, process_start: "unverified".into() }),
    };
    assert_eq!(
        owner.to_json(),
        r#"{"pid":42,"processStart":"Tue Dec  9 10:00:00 2026","nonce":"n-1","role":"gmax","acquiredAt":1765300000123,"activeHelper":{"pid":43,"processStart":"unverified"}}"#
    );
    assert_eq!(Owner::from_value(&serde_json::from_str(&owner.to_json()).unwrap()), Some(owner));
}

#[test]
fn read_owner_applies_nodes_shape_rules() {
    let ok = r#"{"pid":1.5,"processStart":"s","nonce":"n","role":"r","acquiredAt":0}"#;
    assert!(Owner::from_value(&serde_json::from_str(ok).unwrap()).is_some());
    for bad in [
        r#"{"processStart":"s","nonce":"n","role":"r","acquiredAt":0}"#,
        r#"{"pid":"1","processStart":"s","nonce":"n","role":"r","acquiredAt":0}"#,
        r#"{"pid":1,"processStart":"s","nonce":"n","role":"r"}"#,
        r#"{"pid":1,"processStart":"s","nonce":"n","role":"r","acquiredAt":0,"activeHelper":null}"#,
        r#"{"pid":1,"processStart":"s","nonce":"n","role":"r","acquiredAt":0,"activeHelper":{"pid":0,"processStart":"x"}}"#,
        r#"{"pid":1,"processStart":"s","nonce":"n","role":"r","acquiredAt":0,"activeHelper":{"pid":2,"processStart":""}}"#,
        r#"[1]"#,
    ] {
        assert!(Owner::from_value(&serde_json::from_str(bad).unwrap()).is_none(), "{bad}");
    }
}

#[test]
fn shared_writes_a_private_marker_and_release_removes_it() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let mut lease = StoreLease::acquire_shared(opts(&store, 10.0, &probe)).unwrap();
    let marker = lease.paths().readers_dir.join(format!("{}.json", lease.owner.nonce));
    let text = fs::read_to_string(&marker).unwrap();
    assert_eq!(text, format!("{}\n", lease.owner.to_json()));
    assert_eq!(fs::metadata(&marker).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!lock::lock_path(&lease.paths().root).exists(), "the intent lock is not left behind");
    lease.release().unwrap();
    assert!(!marker.exists());
}

#[test]
fn shared_waits_on_a_live_intent_and_times_out_naming_it() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let mut ex = StoreLease::acquire_exclusive(opts(&store, 10.0, &probe)).unwrap();
    let t = timeout_of(StoreLease::acquire_shared(opts(&store, 11.0, &probe)).err().unwrap());
    assert_eq!(t.message, "Timed out waiting for exclusive store intent to clear");
    assert_eq!(t.blockers, vec![ex.owner.clone()]);
    assert_eq!(fs::read_dir(&ex.paths().readers_dir).unwrap().count(), 0, "the waiting reader left no marker");
    ex.release().unwrap();
    assert!(StoreLease::acquire_shared(opts(&store, 11.0, &probe)).is_ok());
}

#[test]
fn exclusive_waits_for_live_readers_then_gives_its_intent_back() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let reader = StoreLease::acquire_shared(opts(&store, 10.0, &probe)).unwrap();
    let t = timeout_of(StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).err().unwrap());
    assert_eq!(t.message, "Timed out waiting for shared store owners to close");
    assert_eq!(t.blockers, vec![reader.owner.clone()]);
    assert!(!reader.paths().intent_dir.exists(), "a failed exclusive acquire releases its intent");
}

#[test]
fn exclusive_waits_on_another_intent() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let ex = StoreLease::acquire_exclusive(opts(&store, 10.0, &probe)).unwrap();
    let t = timeout_of(StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).err().unwrap());
    assert_eq!(t.message, "Timed out waiting to acquire exclusive store intent");
    assert_eq!(t.blockers, vec![ex.owner.clone()]);
}

#[test]
fn a_dead_or_reused_intent_is_taken_over() {
    for (dead, reused) in [(vec![10.0], vec![]), (vec![], vec![10.0])] {
        let store = scratch();
        let alive = table_probe(&[], &[], &[]);
        let old = StoreLease::acquire_exclusive(opts(&store, 10.0, &alive)).unwrap();
        let probe = table_probe(&dead, &reused, &[]);
        let lease = StoreLease::acquire_shared(opts(&store, 11.0, &probe)).unwrap();
        assert!(!old.paths().intent_dir.exists());
        assert_eq!(lease.mode, Mode::Shared);
    }
}

#[test]
fn an_unknown_owner_keeps_blocking() {
    let store = scratch();
    let alive = table_probe(&[], &[], &[]);
    let _old = StoreLease::acquire_shared(opts(&store, 10.0, &alive)).unwrap();
    let probe = table_probe(&[], &[], &[10.0]);
    let t = timeout_of(StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).err().unwrap());
    assert_eq!(t.blockers.len(), 1);
}

#[test]
fn dead_readers_are_removed_by_an_exclusive_acquire() {
    let store = scratch();
    let alive = table_probe(&[], &[], &[]);
    let old = StoreLease::acquire_shared(opts(&store, 10.0, &alive)).unwrap();
    let marker = old.paths().readers_dir.join(format!("{}.json", old.owner.nonce));
    let probe = table_probe(&[10.0], &[], &[]);
    StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).unwrap();
    assert!(!marker.exists());
}

#[test]
fn an_unreadable_marker_blocks_until_its_grace_ends_then_moves_aside() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let readers = lease_paths(&store).readers_dir;
    fs::create_dir_all(&readers).unwrap();
    let bad = readers.join("torn.json");
    fs::write(&bad, "{\"pid\":").unwrap();
    let t = timeout_of(StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).err().unwrap());
    assert_eq!(t.blockers[0].role, "invalid-marker");
    assert_eq!(t.blockers[0].nonce, "torn.json");
    assert_eq!(t.blockers[0].pid, -1.0);
    lock::set_times(&bad, now_ms() - 61_000).unwrap();
    StoreLease::acquire_exclusive(opts(&store, 11.0, &probe)).unwrap();
    assert!(!bad.exists());
    let moved: Vec<_> = fs::read_dir(lease_paths(&store).root.join("quarantine")).unwrap().flatten().collect();
    assert_eq!(moved.len(), 1);
    assert!(moved[0].file_name().to_string_lossy().starts_with("torn.json.unverified-"));
}

#[test]
fn upgrade_ignores_only_its_own_marker_and_downgrade_keeps_the_store_owned() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let mut shared = StoreLease::acquire_shared(opts(&store, 10.0, &probe)).unwrap();
    let mut ex = shared.upgrade(200, 10, None).unwrap();
    assert!(shared.released());
    assert_eq!(ex.mode, Mode::Exclusive);
    assert_eq!(fs::read_dir(&ex.paths().readers_dir).unwrap().count(), 0);
    let mut back = ex.downgrade(200, 10).unwrap();
    assert!(!ex.paths().intent_dir.exists());
    assert_eq!(fs::read_dir(&back.paths().readers_dir).unwrap().count(), 1);

    // Another process's marker with the same nonce is not ignored.
    let other = StoreLease::acquire_shared(opts(&store, 12.0, &probe)).unwrap();
    let t = timeout_of(back.upgrade(200, 10, None).err().unwrap());
    assert_eq!(t.blockers, vec![other.owner.clone()]);
    assert!(!back.released());
    back.release().unwrap();
}

#[test]
fn verify_exclusive_refuses_readers_and_a_changed_owner() {
    let store = scratch();
    fs::create_dir_all(&store).unwrap();
    let probe = table_probe(&[], &[], &[]);
    let ex = StoreLease::acquire_exclusive(opts(&store, 10.0, &probe)).unwrap();
    ex.verify_exclusive(&store).unwrap();
    let stray = ex.paths().readers_dir.join("x.json");
    fs::write(&stray, "{}").unwrap();
    assert!(format!("{}", ex.verify_exclusive(&store).unwrap_err()).contains("shared store owners to close"));
    fs::remove_file(&stray).unwrap();
    fs::write(ex.paths().readers_dir.join("x.json.n.tmp"), "{}").unwrap();
    ex.verify_exclusive(&store).unwrap();
    let mut changed = ex.owner.clone();
    changed.nonce = "other".into();
    fs::write(&ex.paths().intent_owner_file, changed.to_json()).unwrap();
    assert!(format!("{}", ex.verify_exclusive(&store).unwrap_err()).contains("could not be verified"));
    let shared_store = scratch();
    fs::create_dir_all(&shared_store).unwrap();
    let shared = StoreLease::acquire_shared(opts(&shared_store, 10.0, &probe)).unwrap();
    assert!(shared.verify_exclusive(&shared_store).is_err());
}

#[test]
fn the_intent_lock_is_proper_lockfiles() {
    let store = scratch();
    let paths = lease_paths(&store);
    let lock = lock::lock_path(&paths.root);
    fs::create_dir_all(&lock).unwrap();
    lock::set_times(&lock, now_ms() - 5_000).unwrap();
    assert!(lock::with_lock(&paths.root, || Ok(())).unwrap().is_none(), "a fresh lock is ELOCKED");
    assert!(lock.exists());
    lock::set_times(&lock, now_ms() - 11_000).unwrap();
    assert_eq!(lock::with_lock(&paths.root, || Ok(7)).unwrap(), Some(7), "a stale lock is taken over");
    assert!(!lock.exists());
    // While held, the mtime is the next whole second plus 5 ms.
    lock::with_lock(&paths.root, || {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(&lock)?;
        assert_eq!(m.mtime_nsec(), 5_000_000);
        Ok(())
    })
    .unwrap();
}

#[test]
fn a_held_intent_lock_does_not_stop_a_shared_acquire_from_retrying() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let lock = lock::lock_path(&lease_paths(&store).root);
    fs::create_dir_all(&lock).unwrap();
    // Node ignores ELOCKED in acquireShared and goes on to check the intent.
    let lease = StoreLease::acquire_shared(opts(&store, 10.0, &probe)).unwrap();
    assert_eq!(lease.mode, Mode::Shared);
}

#[test]
fn abort_stops_a_wait() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let _ex = StoreLease::acquire_exclusive(opts(&store, 10.0, &probe)).unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    let mut o = opts(&store, 11.0, &probe);
    o.timeout_ms = 5_000;
    o.abort = Some(flag.clone());
    let f2 = flag.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        f2.store(true, Ordering::SeqCst);
    });
    let started = now_ms();
    let e = StoreLease::acquire_shared(o).err().unwrap();
    assert!(e.downcast_ref::<AbortError>().is_some());
    assert!(now_ms() - started < 1_000);
}

#[test]
fn nonces_are_checked() {
    let store = scratch();
    let probe = table_probe(&[], &[], &[]);
    let mut o = opts(&store, 10.0, &probe);
    o.nonce = Some("../x".into());
    assert_eq!(
        format!("{}", StoreLease::acquire_shared(o).err().unwrap()),
        "Store lease nonce contains invalid characters"
    );
}

fn owner(pid: f64, start: &str, helper: Option<(f64, &str)>) -> Owner {
    Owner {
        pid,
        process_start: start.into(),
        nonce: "n".into(),
        role: "r".into(),
        acquired_at: 0.0,
        active_helper: helper.map(|(pid, s)| Helper { pid, process_start: s.into() }),
    }
}

#[test]
fn probe_rules() {
    let deps = |sig: Result<(), Errno>, start: Option<&str>| {
        let start = start.map(str::to_string);
        ProbeDeps { signal: Box::new(move |_| sig), process_start_of: Box::new(move |_| start.clone()) }
    };
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Err(Errno::Esrch), Some("s"))), ProbeResult::Dead);
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Err(Errno::Other), Some("s"))), ProbeResult::Unknown);
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Err(Errno::Eperm), Some("s"))), ProbeResult::Same);
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Err(Errno::Eperm), Some("t"))), ProbeResult::Reused);
    assert_eq!(probe_owner(&owner(5.0, "unverified", None), &deps(Ok(()), Some("s"))), ProbeResult::Unknown);
    assert_eq!(probe_owner(&owner(5.0, "pid:5:started:99", None), &deps(Ok(()), None)), ProbeResult::Same);
    assert_eq!(probe_owner(&owner(5.0, "pid:6:started:99", None), &deps(Ok(()), None)), ProbeResult::Unknown);
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Ok(()), Some(""))), ProbeResult::Unknown);
    assert_eq!(probe_owner(&owner(5.0, "s", None), &deps(Ok(()), None)), ProbeResult::Unknown);

    // A dead parent with a live or unknown helper keeps the helper's answer.
    let by_pid = |pid_dead: f64| ProbeDeps {
        signal: Box::new(move |pid| if pid == pid_dead { Err(Errno::Esrch) } else { Ok(()) }),
        process_start_of: Box::new(|pid| Some(format!("start-{pid}"))),
    };
    assert_eq!(probe_owner(&owner(5.0, "start-5", Some((6.0, "start-6"))), &by_pid(5.0)), ProbeResult::Same);
    assert_eq!(probe_owner(&owner(5.0, "start-5", Some((6.0, "unverified"))), &by_pid(5.0)), ProbeResult::Unknown);
    assert_eq!(probe_owner(&owner(5.0, "start-5", Some((6.0, "old"))), &by_pid(5.0)), ProbeResult::Dead);
    assert_eq!(probe_owner(&owner(5.0, "start-5", Some((6.0, "start-6"))), &by_pid(6.0)), ProbeResult::Same);
}

#[test]
fn the_real_probe_sees_this_process_and_a_dead_one() {
    let own = probe::current_process_start(std::process::id() as f64);
    assert!(!own.is_empty() && !own.starts_with("pid:"), "ps answered: {own}");
    let deps = probe::default_deps();
    assert_eq!(probe_owner(&owner(std::process::id() as f64, &own, None), &deps), ProbeResult::Same);
    assert_eq!(probe_owner(&owner(std::process::id() as f64, "Mon Jan  1 00:00:00 2001", None), &deps), ProbeResult::Reused);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id() as f64;
    child.wait().unwrap();
    assert_eq!(probe_owner(&owner(pid, "x", None), &deps), ProbeResult::Dead);
}

#[test]
fn owner_write_errors_read_as_node_and_keep_the_errno() {
    let dir = scratch();
    let o = owner(1.0, "s", None);
    let missing = dir.join("absent").join("x.json");
    let e = write_owner_atomic(&missing, &o, false).unwrap_err();
    assert_eq!(e.to_string(), format!("ENOENT: no such file or directory, open '{}.n.tmp'", missing.display()));
    assert_eq!(e.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error), Some(libc::ENOENT));
    fs::create_dir_all(dir.join("taken")).unwrap();
    fs::write(dir.join("taken").join("keep"), "").unwrap();
    let e = write_owner_atomic(&dir.join("taken"), &o, false).unwrap_err();
    let temp = format!("{}.n.tmp", dir.join("taken").display());
    let io = e.downcast_ref::<io::Error>().and_then(io::Error::raw_os_error);
    assert!(matches!(io, Some(libc::EISDIR | libc::ENOTEMPTY | libc::EEXIST)), "{io:?}");
    assert!(e.to_string().ends_with(&format!(", rename '{temp}' -> '{}'", dir.join("taken").display())), "{e}");
}
