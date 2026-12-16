use super::*;
use std::os::unix::fs::PermissionsExt;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn home() -> (Scratch, Paths) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("gmaxd-control-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    let paths = Paths::new(&home, &home.join("daemon.sock"));
    (Scratch(dir), paths)
}

fn owned(start: Start) -> Control {
    match start {
        Start::Owned(c) => c,
        Start::Locked => panic!("locked"),
    }
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn start_and_shutdown_keep_the_markers_as_node_does() {
    let (_d, paths) = home();
    let (socket, pid, lock, draining, h) =
        (paths.socket.clone(), paths.pid.clone(), paths.lock.clone(), paths.draining.clone(), paths.home.clone());
    let mut c = owned(Control::acquire(paths).unwrap());
    assert_eq!(mode(&h), 0o700);
    assert!(lock.is_file());
    assert!(lock_path(&lock).is_dir());
    assert!(!pid.exists(), "the pid is written only after the socket listens");
    std::fs::write(&socket, "").unwrap();
    c.listening().unwrap();
    assert_eq!(mode(&socket), 0o600);
    assert_eq!(std::fs::read_to_string(&pid).unwrap(), std::process::id().to_string());
    // A second start in the same home is ELOCKED.
    assert!(matches!(Control::acquire(Paths::new(&h, &socket)).unwrap(), Start::Locked));
    c.begin_shutdown();
    assert!(!socket.exists() && !pid.exists() && !lock_path(&lock).exists());
    let marker: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&draining).unwrap()).unwrap();
    assert_eq!(marker["pid"], std::process::id());
    c.finish();
    assert!(!draining.exists());
    drop(c);
    assert!(lock.is_file(), "daemon.lock stays, as Node leaves it");
}

#[test]
fn a_failed_start_leaves_no_marker() {
    let (_d, paths) = home();
    let (pid, lock, draining) = (paths.pid.clone(), paths.lock.clone(), paths.draining.clone());
    let c = owned(Control::acquire(paths).unwrap());
    drop(c);
    assert!(!pid.exists() && !draining.exists() && !lock_path(&lock).exists());
}

#[test]
fn a_live_pid_refuses_and_a_dead_one_does_not() {
    let (_d, paths) = home();
    std::fs::create_dir_all(&paths.home).unwrap();
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    std::fs::write(&paths.pid, child.id().to_string()).unwrap();
    let e = assert_startup_available(&paths).unwrap_err().to_string();
    assert_eq!(
        e,
        format!(
            "Daemon PID {} still exists for this Gmax home; startup refused. Request shutdown through its socket and wait for exit.",
            child.id()
        )
    );
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(assert_startup_available(&paths).is_ok());
    std::fs::write(&paths.pid, std::process::id().to_string()).unwrap();
    assert!(assert_startup_available(&paths).is_ok(), "its own pid passes");
}

#[test]
fn an_unparsable_pid_is_set_aside_only_when_no_socket_answers() {
    let (_d, mut paths) = home();
    // A socket path must fit SUN_LEN, which a long TMPDIR can pass.
    paths.socket = PathBuf::from(format!("/tmp/gmaxd-control-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&paths.socket);
    std::fs::create_dir_all(&paths.home).unwrap();
    std::fs::write(&paths.pid, "").unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&paths.socket).unwrap();
    let e = assert_startup_available(&paths).unwrap_err().to_string();
    assert_eq!(e, format!("Cannot verify daemon marker {}; startup refused", paths.pid.display()));
    drop(listener);
    std::fs::remove_file(&paths.socket).unwrap();
    assert!(assert_startup_available(&paths).is_ok());
    assert!(!paths.pid.exists());
    let set_aside = std::fs::read_dir(&paths.home)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().starts_with("daemon.pid.unverified-"));
    assert!(set_aside);
}

#[test]
fn a_draining_marker_for_a_live_pid_refuses_once_stale() {
    let (_d, paths) = home();
    std::fs::create_dir_all(&paths.home).unwrap();
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    // Older than the 90 s grace: not draining, so the live pid refuses.
    std::fs::write(&paths.draining, format!("{{\"pid\":{},\"ts\":{}}}", child.id(), now_ms() - 100_000)).unwrap();
    assert!(assert_startup_available(&paths).unwrap_err().to_string().starts_with("Daemon PID"));
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(assert_startup_available(&paths).is_ok());
}
