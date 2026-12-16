//! `gmax serve` (`src/commands/serve.ts`): a loopback HTTP search adapter
//! backed by the daemon, with `serve status` and `serve stop` over the
//! server registry (`server-registry.ts`). The HTTP/1.1 side writes the bytes
//! Node's `http` module writes for these routes: the same status lines,
//! headers in the same order, keep-alive and close rules, `100 Continue`,
//! `417`, and the parser's `400`/`431` refusals.
//!
//! The idle timer is armed unless `--no-idle-timeout`: 30 minutes, or
//! `GMAX_SERVE_IDLE_TIMEOUT_MS`. A `servers.json` that Node throws on (not an
//! array, an entry that is not an object) is refused with 1 line and exit 1,
//! the file left as it was; a `pid` that is not a whole number from 1 up is
//! never signalled and its entry is pruned (`valid_pid`).

use super::add::{BLOCKED_ROOTS_DESCRIPTION, is_blocked_project_root};
use crate::cli::admin::jsobj::{js_parse, js_pretty};
use crate::cli::footer::truthy;
use crate::cli::home::{cwd, global_root};
use crate::cli::out;
use crate::cli::parse::Invocation;
use crate::cli::read::common::{flag, opt_str, resolve_scope, trim};
use crate::cli::read::search_libs::format_search_warnings;
use crate::cli::store_access::js_string;
use crate::cli::{ipc, js_json, original_argv};
use crate::paths::{ContainOptions, resolve_contained_path};
use crate::sys::net::peer_closed;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOOPBACK_HOST: &str = "127.0.0.1";
const MAX_BODY_BYTES: usize = 1_000_000;
const MAX_HTTP_SEARCH_LIMIT: f64 = 50.0;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_SAFE_INTEGER: f64 = 9007199254740991.0;
/// Set on the `--background` child, which never backgrounds again.
const SERVE_CHILD_ENV: &str = "GMAX_SERVE_CHILD";
const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// `serveIdleTimeoutMs`: `GMAX_SERVE_IDLE_TIMEOUT_MS` (1 to 999999999), or
/// 30 minutes.
fn idle_timeout(raw: Option<&str>) -> Duration {
    match raw {
        Some(v) if (1..=9).contains(&v.len()) && !v.starts_with('0') && v.bytes().all(|b| b.is_ascii_digit()) => {
            Duration::from_millis(v.parse().unwrap_or(0))
        }
        _ => DEFAULT_IDLE_TIMEOUT,
    }
}

/// `shouldBackground`: the child is started with the command line as typed,
/// so `-b` can still be in it, alone or in a group such as `-bp 5000`; the
/// marker is what stops it.
fn should_background(background: bool, marker: Option<&std::ffi::OsStr>) -> bool {
    background && marker.is_none_or(|m| m.is_empty())
}

pub fn run(inv: &Invocation) -> i32 {
    match inv.path.get(1).copied() {
        Some("status") => status(),
        Some("stop") => stop(inv),
        _ => serve(inv),
    }
}

// --- server-registry.ts -----------------------------------------------------

fn registry_path() -> std::path::PathBuf {
    global_root().join("servers.json")
}

/// The 1 line a command prints, exiting 1, for a registry Node throws on.
fn unreadable_registry() -> String {
    format!("Cannot read the server registry {}: it must be a JSON array of server objects.", registry_path().display())
}

/// `loadRegistry()` over the file's text: a missing file or bad JSON is no
/// servers, as in Node. A file that is not an array, or an entry that is not
/// an object, is `Err`: Node throws a TypeError there, and this port refuses
/// and leaves the file alone instead.
fn parse_registry(text: Option<&str>) -> Result<Vec<Value>, ()> {
    let Some(parsed) = text.and_then(js_parse) else { return Ok(vec![]) };
    let Value::Array(items) = parsed else { return Err(()) };
    if items.iter().all(Value::is_object) { Ok(items) } else { Err(()) }
}

fn load_registry() -> Result<Vec<Value>, String> {
    parse_registry(std::fs::read_to_string(registry_path()).ok().as_deref()).map_err(|_| unreadable_registry())
}

fn save_registry(servers: &[Value]) {
    let file = registry_path();
    let result = std::fs::create_dir_all(global_root()).and_then(|_| std::fs::write(&file, js_pretty(&Value::Array(servers.to_vec()))));
    if let Err(e) = result {
        out::error(&format!("Failed to save server registry: Error: {}", out::node_fs_error(&e, "open", &file.display().to_string(), None)));
    }
}

/// A pid this port may signal: a whole JSON number from 1 to `i32::MAX`.
/// Node's `process.kill` coerces text, `[]` (0) and negatives, and 0 or -1
/// would signal a process group or every process; those entries count as
/// not running here, so they are pruned and never signalled.
fn valid_pid(pid: Option<&Value>) -> Option<i32> {
    let n = pid?.as_f64()?;
    (n.fract() == 0.0 && n >= 1.0 && n <= i32::MAX as f64).then_some(n as i32)
}

/// `isProcessRunning(pid)`: `process.kill(pid, 0)` succeeding.
fn is_process_running(pid: Option<&Value>) -> bool {
    valid_pid(pid).is_some_and(|n| crate::sys::process::kill(n, 0).is_ok())
}

fn pid_of(s: &Value) -> Option<&Value> {
    s.get("pid")
}

/// `listServers()`: the live entries, saving the registry when it pruned any.
pub(crate) fn list_servers() -> Result<Vec<Value>, String> {
    let servers = load_registry()?;
    let active: Vec<Value> = servers.iter().filter(|s| is_process_running(pid_of(s))).cloned().collect();
    if active.len() != servers.len() {
        save_registry(&active);
    }
    Ok(active)
}

pub(crate) fn server_for_project(servers: &[Value], root: &str) -> Option<Value> {
    servers.iter().find(|s| s.get("projectRoot").and_then(Value::as_str) == Some(root)).cloned()
}

/// `registerServer(info)`; an unreadable registry is left as it is.
fn register_server(pid: u32, port: u16, root: &str, start: f64) {
    let Ok(servers) = load_registry() else { return };
    let mut servers: Vec<Value> =
        servers.into_iter().filter(|s| is_process_running(pid_of(s))).filter(|s| s.get("projectRoot").and_then(Value::as_str) != Some(root)).collect();
    servers.push(json!({"pid": pid, "port": port, "projectRoot": root, "startTime": start}));
    save_registry(&servers);
}

/// `unregisterServer(pid)`; an unreadable registry is left as it is.
fn unregister_server(pid: u32) {
    let Ok(servers) = load_registry() else { return };
    let servers: Vec<Value> = servers.into_iter().filter(|s| pid_of(s).and_then(Value::as_f64) != Some(pid as f64)).collect();
    save_registry(&servers);
}

fn js_str(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

// --- serve status / serve stop ----------------------------------------------

fn status() -> i32 {
    let servers = match list_servers() {
        Ok(s) => s,
        Err(e) => {
            out::error(&e);
            return 1;
        }
    };
    if servers.is_empty() {
        out::log("No running servers found.");
        return 0;
    }
    out::log("Running servers:");
    for s in &servers {
        out::log(&format!("- PID: {} | Port: {} | Root: {}", js_str(s.get("pid")), js_str(s.get("port")), js_str(s.get("projectRoot"))));
    }
    0
}

/// `process.kill(pid, "SIGTERM")`; `Err` is its error's text.
fn kill_term(pid: Option<&Value>) -> Result<(), String> {
    let Some(n) = valid_pid(pid) else { return Err("Error: kill EINVAL".into()) };
    crate::sys::process::kill(n, crate::sys::process::SIGTERM).map_err(|e| format!("Error: kill {}", ipc::errno_name(&e)))
}

fn stop(inv: &Invocation) -> i32 {
    let servers = match list_servers() {
        Ok(s) => s,
        Err(e) => {
            out::error(&e);
            return 1;
        }
    };
    if flag(inv, "all") {
        let mut count = 0;
        for s in &servers {
            match kill_term(s.get("pid")) {
                Ok(()) => count += 1,
                Err(e) => out::error(&format!("Failed to stop PID {}: {e}", js_str(s.get("pid")))),
            }
        }
        out::log(&format!("Stopped {count} servers."));
        return 0;
    }
    let root = crate::cli::project::find_project_root(&cwd());
    let Some(server) = server_for_project(&servers, &root) else {
        out::log(&format!("No server found for {root}"));
        return 0;
    };
    match kill_term(server.get("pid")) {
        Ok(()) => out::log(&format!("Stopped server for {root} (PID: {})", js_str(server.get("pid")))),
        Err(e) => out::error(&format!("Failed to stop PID {}: {e}", js_str(server.get("pid")))),
    }
    0
}

// --- serve --------------------------------------------------------------------

/// `Number.parseInt(s, 10)`: `NaN` with no leading digits.
fn parse_int(s: &str) -> f64 {
    let t = s.trim_start_matches(crate::cli::read::common::js_space);
    if t.starts_with(char::is_whitespace) {
        return f64::NAN;
    }
    crate::cli::read::common::parse_int(t)
}

/// `path.basename(root).replace(/[^a-zA-Z0-9._-]/g, "_")`, per UTF-16 unit.
fn safe_name(root: &str) -> String {
    let mut out = String::new();
    for c in crate::walk::node_path::basename(root).chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('_', c.len_utf16()));
        }
    }
    out
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

fn serve(inv: &Invocation) -> i32 {
    let port_text = opt_str(inv, "port").unwrap_or("4444").to_string();
    let port = parse_int(&port_text);
    let here = cwd();
    let root = crate::cli::project::find_project_root(&here);
    if crate::walk::private::blocked(&here) || crate::walk::private::blocked(&root) {
        out::error(crate::walk::private::READ_REFUSAL);
        return 1;
    }
    if !(1.0..=65535.0).contains(&port) {
        out::error(&format!("Invalid port: {port_text}"));
        return 1;
    }
    if is_blocked_project_root(&root) {
        out::error(&format!(
            "Refusing to serve {root}: this path is blocked from indexing.\n(Blocked: {BLOCKED_ROOTS_DESCRIPTION}.)\nPick a specific project subdirectory instead."
        ));
        return 1;
    }
    if flag(inv, "cpu") {
        out::error("--cpu is now configured on the daemon. Run `gmax config --embed-mode cpu`, then start serve again.");
        return 1;
    }
    let servers = match list_servers() {
        Ok(s) => s,
        Err(e) => {
            out::error(&e);
            return 1;
        }
    };
    if let Some(existing) = server_for_project(&servers, &root)
        && is_process_running(existing.get("pid"))
    {
        out::log(&format!(
            "Server already running for {root} (PID: {}, Port: {})",
            js_str(existing.get("pid")),
            js_str(existing.get("port"))
        ));
        return 0;
    }
    if should_background(flag(inv, "background"), std::env::var_os(SERVE_CHILD_ENV).as_deref()) {
        return background(&root, &here);
    }
    foreground(inv, root, port as u16)
}

/// `openRotatedLog(logPath)`: rotated to `.prev` past 5 MB, opened to append.
fn open_rotated_log(file: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(file).is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        let mut prev = file.as_os_str().to_owned();
        prev.push(".prev");
        let _ = std::fs::rename(file, prev);
    }
    std::fs::OpenOptions::new().create(true).append(true).open(file)
}

/// `--background`: the same command line, detached and marked with
/// `GMAX_SERVE_CHILD`, its output appended to `logs/server-<name>.log`.
fn background(root: &str, here: &str) -> i32 {
    let args = original_argv();
    let log_file = global_root().join("logs").join(format!("server-{}.log", safe_name(root)));
    let spawned = (|| -> std::io::Result<u32> {
        let out_log = open_rotated_log(&log_file)?;
        let err_log = open_rotated_log(&log_file)?;
        let exe = std::env::current_exe()?;
        let mut cmd = crate::sys::process::gmax_cli(exe);
        cmd.args(&args)
            .current_dir(here)
            .env("GMAX_BACKGROUND", "true")
            .env(SERVE_CHILD_ENV, "1")
            .stdin(std::process::Stdio::null())
            .stdout(out_log)
            .stderr(err_log);
        crate::sys::process::detach_session(&mut cmd);
        Ok(cmd.spawn()?.id())
    })();
    match spawned {
        Ok(pid) => {
            out::log(&format!("Started background server (PID: {pid})"));
            0
        }
        Err(e) => {
            out::error(&format!("Failed to start background server: {e}"));
            1
        }
    }
}

// --- The running server -------------------------------------------------------

struct Conn {
    stream: TcpStream,
    /// A request is being read or answered (`ConnectionsList.active`, or a
    /// response not yet finished).
    busy: Arc<AtomicBool>,
}

struct Srv {
    root: String,
    pid: u32,
    /// `startupAc`: set once shutdown begins.
    stopping: AtomicBool,
    /// Each running request's abort signal.
    active: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    conns: Mutex<HashMap<u64, Conn>>,
    listener: Mutex<Option<TcpListener>>,
    registered: AtomicBool,
    last_activity: Mutex<Instant>,
    next_id: AtomicU64,
}

static SERVER: OnceLock<Arc<Srv>> = OnceLock::new();
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
static SIGNAL_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
/// Startup is waiting on `ensure-project`, and has reported its abort.
static ENSURING: AtomicBool = AtomicBool::new(false);
static ENSURE_REPORTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    let fd = SIGNAL_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = 1u8;
        // SAFETY: write(2) is async-signal-safe; the pipe outlives the process.
        unsafe { libc::write(fd, (&b as *const u8).cast(), 1) };
    }
}

/// `process.once("SIGINT" | "SIGTERM", () => shutdown())`: each signal's
/// first delivery starts the shutdown, and its handler then resets to the
/// default, as a `once` listener leaves none behind.
#[cfg(unix)]
fn install_signals() {
    let mut fds = [0; 2];
    // SAFETY: pipe2 (pipe and fcntl on macOS, which has no pipe2) fills
    // `fds`; sigaction installs a handler that only writes to the pipe.
    unsafe {
        #[cfg(target_os = "linux")]
        let opened = libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) == 0;
        #[cfg(not(target_os = "linux"))]
        let opened = libc::pipe(fds.as_mut_ptr()) == 0
            && fds.iter().all(|&fd| libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == 0);
        if !opened {
            return;
        }
        SIGNAL_FD.store(fds[1], Ordering::SeqCst);
        for sig in [libc::SIGINT, libc::SIGTERM] {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
    let read_fd = fds[0];
    std::thread::spawn(move || {
        let mut b = 0u8;
        // SAFETY: a blocking 1-byte read from the pipe's read end.
        while unsafe { libc::read(read_fd, (&mut b as *mut u8).cast(), 1) } < 0 {}
        shutdown(0);
    });
}

/// Ctrl+C, the one Node raises SIGINT for on Windows, starts the shutdown;
/// a second one ends the process.
#[cfg(windows)]
fn install_signals() {
    crate::sys::process::on_stop(|_| {
        shutdown(0);
    });
}

/// `shutdown(code)`: aborts startup and every running request, closes the
/// listener and idle connections, waits up to 5 s for the rest
/// (`closeServer`), unregisters and exits. A second call waits for the first.
fn shutdown(code: i32) -> ! {
    if SHUTDOWN.swap(true, Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
    if let Some(srv) = SERVER.get() {
        srv.stopping.store(true, Ordering::SeqCst);
        for flag in srv.active.lock().unwrap().drain().map(|(_, f)| f) {
            flag.store(true, Ordering::SeqCst);
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        while ENSURING.load(Ordering::SeqCst) && !ENSURE_REPORTED.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let listening = srv.listener.lock().unwrap().take();
        if let Some(listener) = listening {
            crate::sys::net::wake_accept(&listener);
            drop(listener);
            for c in srv.conns.lock().unwrap().values() {
                if !c.busy.load(Ordering::SeqCst) {
                    let _ = c.stream.shutdown(Shutdown::Both);
                }
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while !srv.conns.lock().unwrap().is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            for c in srv.conns.lock().unwrap().values() {
                let _ = c.stream.shutdown(Shutdown::Both);
            }
        }
        if srv.registered.load(Ordering::SeqCst) {
            unregister_server(srv.pid);
        }
    }
    std::process::exit(code)
}

fn startup_failed(message: &str) -> ! {
    out::error(&format!("Serve failed: {message}"));
    shutdown(1)
}

fn stopping() -> bool {
    SERVER.get().is_some_and(|s| s.stopping.load(Ordering::SeqCst))
}

fn foreground(inv: &Invocation, root: String, port: u16) -> i32 {
    let srv = Arc::new(Srv {
        root,
        pid: std::process::id(),
        stopping: AtomicBool::new(false),
        active: Mutex::new(HashMap::new()),
        conns: Mutex::new(HashMap::new()),
        listener: Mutex::new(None),
        registered: AtomicBool::new(false),
        last_activity: Mutex::new(Instant::now()),
        next_id: AtomicU64::new(0),
    });
    let _ = SERVER.set(srv.clone());
    install_signals();

    match ipc::ensure_daemon_running() {
        Ok(true) => {}
        Ok(false) => startup_failed(if crate::cli::store_access::daemon_bypassed() {
            "gmax serve needs the gmax daemon, and GMAX_NO_DAEMON=1 is set, so none was started; unset GMAX_NO_DAEMON to run it"
        } else {
            "Could not start the gmax daemon"
        }),
        Err(e) => startup_failed(&e),
    }
    if stopping() {
        startup_failed("Aborted");
    }
    // `sendStreamingCommand(..., { signal: startupAc.signal })`: a shutdown
    // while it waits rejects it with "Aborted", which is reported before the
    // shutdown exits.
    let (tx, rx) = std::sync::mpsc::channel();
    let cmd = json!({"cmd": "ensure-project", "root": srv.root});
    std::thread::spawn(move || {
        let _ = tx.send(ipc::send_streaming(&cmd, |_| {}, None));
    });
    ENSURING.store(true, Ordering::SeqCst);
    let ensured = loop {
        if stopping() {
            out::error("Serve failed: Aborted");
            ENSURE_REPORTED.store(true, Ordering::SeqCst);
            loop {
                std::thread::park();
            }
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(r) => break r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break Err("connection closed before done".into()),
        }
    };
    ENSURING.store(false, Ordering::SeqCst);
    match ensured {
        Ok(done) if truthy(done.get("ok")) => {}
        Ok(done) => startup_failed(&match done.get("error") {
            None | Some(Value::Null) => "project setup failed".to_string(),
            Some(e) => js_string(e),
        }),
        Err(_) if stopping() => startup_failed("Aborted"),
        Err(e) => startup_failed(&e),
    }
    if stopping() {
        startup_failed("Aborted");
    }

    let (listener, actual) = match listen_on_loopback(port, 10) {
        Ok(l) => l,
        Err(e) => startup_failed(&e),
    };
    let listen_fd = listener.try_clone().ok();
    *srv.listener.lock().unwrap() = Some(listener);
    register_server(srv.pid, actual, &srv.root, now_ms());
    srv.registered.store(true, Ordering::SeqCst);
    if flag(inv, "idleTimeout") {
        let srv = srv.clone();
        let idle = idle_timeout(std::env::var("GMAX_SERVE_IDLE_TIMEOUT_MS").ok().as_deref());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(idle.min(Duration::from_secs(60)));
                if srv.last_activity.lock().unwrap().elapsed() > idle {
                    shutdown(0);
                }
            }
        });
    }
    if std::env::var("GMAX_BACKGROUND").map_or(true, |v| v.is_empty()) {
        out::log(&format!("gmax server listening on http://{LOOPBACK_HOST}:{actual} ({})", srv.root));
    }
    let Some(listener) = listen_fd else { shutdown(1) };
    for stream in listener.incoming() {
        if stopping() {
            break;
        }
        let Ok(stream) = stream else { continue };
        let srv = srv.clone();
        std::thread::spawn(move || connection(srv, stream));
    }
    loop {
        std::thread::park();
    }
}

/// `listenOnLoopback(server, startPort, attempts)`: the next port on
/// `EADDRINUSE`; any other failure is Node's `listen` error text.
fn listen_on_loopback(start: u16, attempts: u32) -> Result<(TcpListener, u16), String> {
    for k in 0..attempts {
        let port = start as u32 + k;
        if port > 65535 {
            return Err(format!("options.port should be >= 0 and < 65536. Received type number ({port})."));
        }
        match TcpListener::bind((LOOPBACK_HOST, port as u16)) {
            Ok(l) => {
                let actual = l.local_addr().map(|a| a.port()).unwrap_or(port as u16);
                return Ok((l, actual));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(e) => {
                let code = ipc::errno_name(&e);
                let text = match e.raw_os_error() {
                    Some(libc::EACCES) => "permission denied".to_string(),
                    Some(libc::EADDRNOTAVAIL) => "address not available".to_string(),
                    _ => e.to_string(),
                };
                let code = if e.raw_os_error() == Some(libc::EADDRNOTAVAIL) { "EADDRNOTAVAIL".to_string() } else { code };
                return Err(format!("listen {code}: {text} {LOOPBACK_HOST}:{port}"));
            }
        }
    }
    Err(format!("Could not find an open port between {start} and {}", start as u32 + attempts - 1))
}

// --- HTTP/1.1 as Node's server speaks it ------------------------------------

/// llhttp's methods; any other fails the parse.
const METHODS: &[&str] = &[
    "DELETE", "GET", "HEAD", "POST", "PUT", "CONNECT", "OPTIONS", "TRACE", "COPY", "LOCK", "MKCOL", "MOVE", "PROPFIND",
    "PROPPATCH", "SEARCH", "UNLOCK", "BIND", "REBIND", "UNBIND", "ACL", "REPORT", "MKACTIVITY", "CHECKOUT", "MERGE", "M-SEARCH",
    "NOTIFY", "SUBSCRIBE", "UNSUBSCRIBE", "PATCH", "PURGE", "MKCALENDAR", "LINK", "UNLINK", "SOURCE", "QUERY",
];

struct Request {
    method: String,
    url: String,
    /// HTTP/1.1, where a request without `Host` is refused and `Expect` is
    /// honored.
    v11: bool,
    /// llhttp's `shouldKeepAlive`.
    keep_alive: bool,
    /// `useChunkedEncodingByDefault`: true on 1.1; on other versions only
    /// when the `TE` header names chunked. Without it no `Content-Length` is
    /// written and the connection closes after the response.
    framed: bool,
    host: bool,
    expect: Option<String>,
    body: Body,
}

#[derive(Clone, Copy)]
enum Body {
    Length(usize),
    Chunked,
}

enum ParseError {
    BadRequest,
}

fn token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn parse_head(head: &[u8]) -> Result<Request, ParseError> {
    let text = std::str::from_utf8(head).map_err(|_| ParseError::BadRequest)?;
    let mut lines = text.split("\r\n");
    let line = lines.next().unwrap_or("");
    let mut parts = line.split(' ');
    let (Some(method), Some(url), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(ParseError::BadRequest);
    };
    if !METHODS.contains(&method) || url.is_empty() {
        return Err(ParseError::BadRequest);
    }
    // llhttp's accepted versions.
    let (major, minor) = match version {
        "HTTP/1.1" => (1, 1),
        "HTTP/1.0" => (1, 0),
        "HTTP/2.0" => (2, 0),
        "HTTP/3.0" => (3, 0),
        "HTTP/0.9" => (0, 9),
        _ => return Err(ParseError::BadRequest),
    };
    let mut length: Option<usize> = None;
    let mut chunked = false;
    let mut transfer = false;
    let mut connection: Vec<String> = vec![];
    let mut expect = None;
    let mut host = false;
    let mut te_chunked = false;
    for h in lines {
        let Some((name, value)) = h.split_once(':') else { return Err(ParseError::BadRequest) };
        if name.is_empty() || !name.bytes().all(token_char) {
            return Err(ParseError::BadRequest);
        }
        let value = value.trim_matches([' ', '\t']);
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) || length.is_some() {
                    return Err(ParseError::BadRequest);
                }
                length = Some(value.parse().map_err(|_| ParseError::BadRequest)?);
            }
            "transfer-encoding" => {
                transfer = true;
                chunked = value.eq_ignore_ascii_case("chunked");
            }
            "connection" => connection.extend(value.split(',').map(|v| v.trim().to_ascii_lowercase())),
            "expect" => expect = Some(value.to_string()),
            "host" => host = true,
            "te" => te_chunked |= chunk_expression(value),
            _ => {}
        }
    }
    if transfer && (length.is_some() || !chunked) {
        return Err(ParseError::BadRequest);
    }
    let keep_alive = if major > 0 && minor > 0 && minor != 9 {
        !connection.iter().any(|c| c == "close")
    } else {
        connection.iter().any(|c| c == "keep-alive")
    };
    let framed = if major < 1 || minor < 1 { te_chunked } else { true };
    let body = if chunked { Body::Chunked } else { Body::Length(length.unwrap_or(0)) };
    Ok(Request {
        method: method.to_string(),
        url: url.to_string(),
        v11: major == 1 && minor == 1,
        keep_alive,
        framed,
        host,
        expect,
        body,
    })
}

/// `/(?:^|\W)chunked(?:$|\W)/i`.
fn chunk_expression(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let word = |b: Option<&u8>| b.is_none_or(|c| !(c.is_ascii_alphanumeric() || *c == b'_'));
    lower.match_indices("chunked").any(|(i, _)| word(i.checked_sub(1).map(|j| &lower.as_bytes()[j])) && word(lower.as_bytes().get(i + 7)))
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        413 => "Payload Too Large",
        417 => "Expectation Failed",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "unknown",
    }
}

/// `new Date().toUTCString()`.
fn http_date() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let name = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(month - 1) as usize];
    format!("{weekday}, {day:02} {name} {year} {:02}:{:02}:{:02} GMT", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The connection's socket and what it has read but not yet parsed.
struct Wire {
    stream: TcpStream,
    buf: Vec<u8>,
    busy: Arc<AtomicBool>,
    /// The response sent closes the connection (`res._last`).
    last: bool,
}

enum Read_ {
    Data,
    /// The client ended its side.
    Eof,
    /// A socket error or the read timed out.
    Closed,
}

impl Wire {
    fn fill(&mut self, timeout: Duration) -> Read_ {
        let _ = self.stream.set_read_timeout(Some(timeout));
        let mut chunk = [0u8; 65536];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return Read_::Eof,
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    return Read_::Data;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Read_::Closed,
            }
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        let _ = self.stream.write_all(bytes);
    }

    /// `writeJson(res, status, body)` and `res.end()`: Node's header block.
    fn respond(&mut self, req: &Request, status: u16, body: &Value) {
        let text = out::json_stringify(body);
        let has_body = req.method != "HEAD";
        let mut head = format!("HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\n", reason(status));
        head.push_str(&format!("Date: {}\r\n", http_date()));
        self.connection_header(req, &mut head);
        if has_body && req.framed {
            head.push_str(&format!("Content-Length: {}\r\n", text.len()));
        } else if has_body {
            self.last = true;
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        if has_body {
            bytes.extend_from_slice(text.as_bytes());
        }
        self.write(&bytes);
    }

    /// `res.writeHead(status[, ["Connection", "close"]]); res.end()`: no
    /// length is known, so the body is chunked and empty.
    fn respond_empty(&mut self, req: &Request, status: u16, close: bool) {
        let has_body = req.method != "HEAD";
        let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
        if close {
            head.push_str(&format!("Connection: close\r\nDate: {}\r\n", http_date()));
            self.last = true;
        } else {
            head.push_str(&format!("Date: {}\r\n", http_date()));
            self.connection_header(req, &mut head);
        }
        let chunked = has_body && req.framed;
        if chunked {
            head.push_str("Transfer-Encoding: chunked\r\n");
        } else if has_body {
            self.last = true;
        }
        head.push_str("\r\n");
        if chunked {
            head.push_str("0\r\n\r\n");
        }
        self.write(head.as_bytes());
    }

    /// Node's own `Connection` header: keep-alive only when the request
    /// asked for it and the response can be framed.
    fn connection_header(&mut self, req: &Request, head: &mut String) {
        if req.keep_alive && req.framed {
            head.push_str("Connection: keep-alive\r\nKeep-Alive: timeout=5\r\n");
        } else {
            head.push_str("Connection: close\r\n");
            self.last = true;
        }
    }

}

/// The request body as it arrives: `Ok(None)` once it has ended.
struct BodyReader {
    framing: Body,
    remaining: usize,
    done: bool,
    /// Chunked framing: bytes left in the current chunk.
    chunk_left: usize,
}

impl BodyReader {
    fn new(framing: Body) -> BodyReader {
        let remaining = match framing {
            Body::Length(n) => n,
            Body::Chunked => 0,
        };
        let done = matches!(framing, Body::Length(0));
        BodyReader { framing, remaining, done, chunk_left: 0 }
    }

    /// The next piece of body from `wire`, reading more as needed. `Err` is a
    /// closed connection or a malformed chunk.
    fn next(&mut self, wire: &mut Wire) -> Result<Option<Vec<u8>>, ()> {
        if self.done {
            return Ok(None);
        }
        loop {
            match self.framing {
                Body::Length(_) => {
                    if !wire.buf.is_empty() {
                        let n = wire.buf.len().min(self.remaining);
                        let piece: Vec<u8> = wire.buf.drain(..n).collect();
                        self.remaining -= n;
                        self.done = self.remaining == 0;
                        return Ok(Some(piece));
                    }
                }
                Body::Chunked => {
                    if self.chunk_left > 0 && self.chunk_left != usize::MAX {
                        if !wire.buf.is_empty() {
                            let n = wire.buf.len().min(self.chunk_left);
                            let piece: Vec<u8> = wire.buf.drain(..n).collect();
                            self.chunk_left -= n;
                            if self.chunk_left == 0 {
                                self.chunk_left = usize::MAX;
                            }
                            return Ok(Some(piece));
                        }
                    } else if self.chunk_left == usize::MAX {
                        if wire.buf.len() >= 2 {
                            if &wire.buf[..2] != b"\r\n" {
                                bad_request(wire, 400);
                                return Err(());
                            }
                            wire.buf.drain(..2);
                            self.chunk_left = 0;
                            continue;
                        }
                    } else if let Some(i) = wire.buf.windows(2).position(|w| w == b"\r\n") {
                        let line = String::from_utf8_lossy(&wire.buf[..i]).to_string();
                        let size_text = line.split(';').next().unwrap_or("").trim();
                        let Ok(size) = usize::from_str_radix(size_text, 16) else {
                            bad_request(wire, 400);
                            return Err(());
                        };
                        if size == 0 {
                            // The last chunk, then trailers up to an empty line.
                            match wire.buf[i + 2..].windows(2).position(|w| w == b"\r\n") {
                                Some(0) => {
                                    wire.buf.drain(..i + 4);
                                    self.done = true;
                                    return Ok(None);
                                }
                                Some(j) => {
                                    let trailer_end = wire.buf[i + 2..].windows(4).position(|w| w == b"\r\n\r\n");
                                    if let Some(t) = trailer_end {
                                        wire.buf.drain(..i + 2 + t + 4);
                                        self.done = true;
                                        return Ok(None);
                                    }
                                    let _ = j;
                                }
                                None => {}
                            }
                        } else {
                            wire.buf.drain(..i + 2);
                            self.chunk_left = size;
                            continue;
                        }
                    }
                }
            }
            match wire.fill(Duration::from_secs(60)) {
                Read_::Data => {}
                // `parser.finish()` fails mid-body: the parser's 400.
                Read_::Eof => {
                    bad_request(wire, 400);
                    return Err(());
                }
                Read_::Closed => return Err(()),
            }
        }
    }

    /// Reads and drops what is left (`req._dump()`).
    fn drain(&mut self, wire: &mut Wire) -> Result<(), ()> {
        while self.next(wire)?.is_some() {}
        Ok(())
    }
}

fn connection(srv: Arc<Srv>, stream: TcpStream) {
    let id = srv.next_id.fetch_add(1, Ordering::SeqCst);
    let busy = Arc::new(AtomicBool::new(false));
    let Ok(clone) = stream.try_clone() else { return };
    srv.conns.lock().unwrap().insert(id, Conn { stream: clone, busy: busy.clone() });
    if stopping() {
        let _ = stream.shutdown(Shutdown::Both);
    }
    let mut wire = Wire { stream, buf: vec![], busy, last: false };
    serve_connection(&srv, &mut wire, id);
    let _ = wire.stream.shutdown(Shutdown::Both);
    srv.conns.lock().unwrap().remove(&id);
}

fn bad_request(wire: &mut Wire, status: u16) {
    wire.write(format!("HTTP/1.1 {status} {}\r\nConnection: close\r\n\r\n", reason(status)).as_bytes());
}

fn serve_connection(srv: &Arc<Srv>, wire: &mut Wire, id: u64) {
    let mut first = true;
    loop {
        // Between requests: the server's 60 s timeout before the first one,
        // `keepAliveTimeout` plus its 1 s buffer after a response.
        let idle = if first { Duration::from_secs(60) } else { Duration::from_secs(6) };
        let head_end = loop {
            if let Some(i) = wire.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if wire.buf.len() > MAX_HEADER_BYTES {
                wire.busy.store(true, Ordering::SeqCst);
                bad_request(wire, 431);
                return;
            }
            let wait = if wire.buf.is_empty() { idle } else { Duration::from_secs(60) };
            match wire.fill(wait) {
                Read_::Data => {}
                Read_::Eof if !wire.buf.is_empty() => return bad_request(wire, 400),
                Read_::Eof | Read_::Closed => return,
            }
            if !wire.buf.is_empty() {
                wire.busy.store(true, Ordering::SeqCst);
            }
        };
        first = false;
        if head_end > MAX_HEADER_BYTES {
            bad_request(wire, 431);
            return;
        }
        let head: Vec<u8> = wire.buf.drain(..head_end + 4).collect();
        let req = match parse_head(&head[..head_end]) {
            Ok(r) => r,
            Err(ParseError::BadRequest) => return bad_request(wire, 400),
        };
        let mut body = BodyReader::new(req.body);
        *srv.last_activity.lock().unwrap() = Instant::now();

        if req.v11 && !req.host {
            wire.busy.store(true, Ordering::SeqCst);
            return wire.respond_empty(&req, 400, true);
        }
        let mut dispatch = true;
        if req.v11
            && let Some(expect) = &req.expect
        {
            if expect.eq_ignore_ascii_case("100-continue") {
                wire.write(b"HTTP/1.1 100 Continue\r\n\r\n");
            } else {
                wire.respond_empty(&req, 417, false);
                dispatch = false;
            }
        }
        let finished = if dispatch { handle(srv, wire, &req, &mut body, id) } else { true };
        if !finished {
            return;
        }
        if body.drain(wire).is_err() {
            return;
        }
        wire.busy.store(false, Ordering::SeqCst);
        if wire.last {
            return;
        }
    }
}

/// The request handler. `false` when the connection is done (a request
/// aborted, the client gone).
fn handle(srv: &Arc<Srv>, wire: &mut Wire, req: &Request, body: &mut BodyReader, id: u64) -> bool {
    if req.method == "GET" && req.url == "/health" {
        wire.respond(req, 200, &json!({"status": "ok", "capabilities": {"perFileSearch": 1, "historySearch": 1}}));
        return true;
    }
    let abort = Arc::new(AtomicBool::new(false));
    srv.active.lock().unwrap().insert(id, abort.clone());
    let result = route(srv, wire, req, body, &abort);
    srv.active.lock().unwrap().remove(&id);
    match result {
        Ok((status, value)) => {
            wire.respond(req, status, &value);
            true
        }
        // Aborted: nothing is written.
        Err(()) => false,
    }
}

/// `HttpRequestError(status, code)`.
fn http_error(status: u16, code: &str) -> (u16, Value) {
    (status, json!({"error": code}))
}

/// `daemonErrorStatus(error)`.
fn daemon_error_status(error: Option<&Value>) -> u16 {
    match error.and_then(Value::as_str) {
        Some("busy" | "rebuilding") => 503,
        Some("project not registered" | "project not watched") => 404,
        Some("invalid limit" | "invalid path") => 400,
        _ => 500,
    }
}

/// `{ error: response.error ?? fallback }` with `daemonErrorStatus`.
fn daemon_failure(resp: &Value, fallback: &str) -> (u16, Value) {
    let error = match resp.get("error") {
        None | Some(Value::Null) => json!(fallback),
        Some(e) => e.clone(),
    };
    (daemon_error_status(resp.get("error")), json!({"error": error}))
}

/// `response.ok` on what the daemon sent: `Err` is the TypeError a `null`
/// response throws.
fn response_ok(resp: &Value) -> Result<bool, (u16, Value)> {
    if resp.is_null() {
        return Err((500, json!({"error": "Cannot read properties of null (reading 'ok')"})));
    }
    Ok(truthy(resp.get("ok")))
}

/// The routes after `/health`. `Err(())` when the request was aborted.
fn route(srv: &Arc<Srv>, wire: &mut Wire, req: &Request, body: &mut BodyReader, abort: &Arc<AtomicBool>) -> Result<(u16, Value), ()> {
    if crate::walk::private::blocked(&srv.root) {
        return Ok(http_error(404, crate::walk::private::READ_REFUSAL));
    }
    let fd = crate::sys::net::sock(&wire.stream);
    // Whether the client has closed its side (`res` `close` before finish).
    let aborted = || abort.load(Ordering::SeqCst) || peer_closed(fd);
    if req.method == "GET" && req.url == "/stats" {
        let resp = js_order(ipc::send_until(&json!({"cmd": "project-stats", "root": srv.root}), Some(10_000), Some(&aborted)));
        if aborted() && peer_closed(fd) {
            return Err(());
        }
        return Ok(match response_ok(&resp) {
            Err(e) => e,
            Ok(false) => daemon_failure(&resp, "stats_failed"),
            Ok(true) => {
                let mut stats = resp.as_object().cloned().unwrap_or_default();
                stats.shift_remove("ok");
                (200, Value::Object(stats))
            }
        });
    }
    if req.method == "POST" && req.url == "/search" {
        let parsed = match read_json_body(wire, body) {
            Ok(v) => v,
            Err(None) => return Err(()),
            Err(Some(e)) => return Ok(e),
        };
        let input = match search_input(&srv.root, &parsed) {
            Ok(i) => i,
            Err(e) => return Ok(e),
        };
        let resp = send_search(&input, &aborted);
        if aborted() && peer_closed(fd) {
            return Err(());
        }
        return Ok(match resp {
            Err(e) => e,
            Ok(resp) => match response_ok(&resp) {
                Err(e) => e,
                Ok(false) => daemon_failure(&resp, "search_failed"),
                Ok(true) => {
                    let mut out = Map::new();
                    let mut data = resp.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
                    crate::cli::read::common::retain_visible_chunks(&mut data);
                    out.insert("results".into(), Value::Array(data));
                    let warnings = format_search_warnings(resp.get("warnings"));
                    if !warnings.is_empty() {
                        out.insert("warnings".into(), json!(warnings));
                    }
                    (200, Value::Object(out))
                }
            },
        });
    }
    Ok(http_error(404, "not_found"))
}

/// The daemon's answer with JavaScript's key order, as `JSON.parse` gives it.
fn js_order(v: Value) -> Value {
    js_parse(&v.to_string()).unwrap_or(v)
}

/// `readJsonBody(req)`: `Err(None)` when the client went away mid-body.
fn read_json_body(wire: &mut Wire, body: &mut BodyReader) -> Result<Map<String, Value>, Option<(u16, Value)>> {
    let mut bytes: Vec<u8> = vec![];
    loop {
        match body.next(wire) {
            Err(()) => return Err(None),
            Ok(None) => break,
            Ok(Some(piece)) => {
                if bytes.len() + piece.len() > MAX_BODY_BYTES {
                    return Err(Some(http_error(413, "payload_too_large")));
                }
                bytes.extend_from_slice(&piece);
            }
        }
    }
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    match js_json::parse(&String::from_utf8_lossy(&bytes)) {
        Some(Value::Object(o)) => Ok(o),
        Some(_) => Err(Some(http_error(400, "invalid_json_object"))),
        None => Err(Some(http_error(400, "invalid_json"))),
    }
}

struct SearchInput {
    query: String,
    limit: f64,
    max_per_file: Option<f64>,
    history: bool,
    path_prefix: String,
    filters: Map<String, Value>,
}

fn optional_string(body: &Map<String, Value>, key: &str) -> Result<Option<String>, (u16, Value)> {
    match body.get(key).map(|v| (v, js_json::str_of(v))) {
        None => Ok(None),
        Some((_, Some(s))) => Ok(Some(s.to_string())),
        Some(_) => Err(http_error(400, &format!("invalid_{key}"))),
    }
}

fn optional_string_array(body: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, (u16, Value)> {
    match body.get(key) {
        None => Ok(None),
        Some(Value::Array(items)) if items.iter().all(|i| js_json::str_of(i).is_some()) => {
            Ok(Some(items.iter().filter_map(Value::as_str).map(String::from).collect()))
        }
        Some(_) => Err(http_error(400, &format!("invalid_{key}"))),
    }
}

fn safe_integer(v: f64) -> bool {
    v.fract() == 0.0 && v.abs() <= MAX_SAFE_INTEGER
}

/// The `/search` handler's checks, in Node's order, up to the filters.
fn search_input(root: &str, body: &Map<String, Value>) -> Result<SearchInput, (u16, Value)> {
    let query = body.get("query").and_then(js_json::str_of).map(|s| trim(s).to_string()).unwrap_or_default();
    if query.is_empty() {
        return Err(http_error(400, "invalid_query"));
    }
    let max_per_file = match body.get("maxPerFile") {
        None => None,
        Some(Value::Number(n)) if n.as_f64().is_some_and(|v| safe_integer(v) && v >= 1.0) => n.as_f64(),
        Some(_) => return Err(http_error(400, "invalid_maxPerFile")),
    };
    let limit = match body.get("limit") {
        None => 10.0,
        Some(Value::Number(n)) => match n.as_f64() {
            Some(v) if v.fract() == 0.0 && (1.0..=MAX_HTTP_SEARCH_LIMIT).contains(&v) => v,
            _ => return Err(http_error(400, "invalid_limit")),
        },
        Some(_) => return Err(http_error(400, "invalid_limit")),
    };
    let requested = optional_string(body, "path")?;
    let ins = optional_string_array(body, "in")?;
    let excludes = optional_string_array(body, "exclude")?;
    let requested = requested.filter(|p| !p.is_empty());
    let scope_ins: Vec<String> = match (&ins, &requested) {
        (Some(i), _) if !i.is_empty() => i.clone(),
        (_, Some(p)) => vec![p.clone()],
        _ => vec![],
    };
    let outside = || http_error(400, "path_outside_project");
    let scope = resolve_scope(root, None, &scope_ins, &excludes.unwrap_or_default()).map_err(|_| outside())?;
    if let Some(p) = &requested {
        resolve_contained_path(root, p, ContainOptions { allow_root: None, verify_existing_target: true }).map_err(|_| outside())?;
    }
    let mut filters = Map::new();
    let file = optional_string(body, "file")?;
    let language = optional_string(body, "lang")?;
    let role = optional_string(body, "role")?;
    for (key, value) in [("file", file), ("language", language), ("role", role)] {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            filters.insert(key.into(), json!(v));
        }
    }
    if !scope.in_prefixes.is_empty() {
        filters.insert("inPrefixes".into(), json!(scope.in_prefixes));
    }
    if !scope.exclude_prefixes.is_empty() {
        filters.insert("excludePrefixes".into(), json!(scope.exclude_prefixes));
    }
    Ok(SearchInput {
        query,
        limit,
        max_per_file,
        history: body.get("history") == Some(&Value::Bool(true)),
        path_prefix: scope.path_prefix,
        filters,
    })
}

/// `sendSearchCommand` with the serve's options: a ping first when
/// `maxPerFile` is set, refusing a daemon without per-file retrieval.
fn send_search(input: &SearchInput, aborted: &dyn Fn() -> bool) -> Result<Value, (u16, Value)> {
    let root = SERVER.get().map(|s| s.root.clone()).unwrap_or_default();
    let mut cmd = Map::new();
    cmd.insert("cmd".into(), json!("search"));
    cmd.insert("projectRoot".into(), json!(root));
    cmd.insert("query".into(), json!(input.query));
    cmd.insert("limit".into(), json!(input.limit as i64));
    if let Some(n) = input.max_per_file {
        cmd.insert("maxPerFile".into(), json!(n as i64));
    }
    if input.history {
        cmd.insert("history".into(), json!(true));
    }
    cmd.insert("pathPrefix".into(), json!(input.path_prefix));
    if !input.filters.is_empty() {
        cmd.insert("filters".into(), Value::Object(input.filters.clone()));
    }
    cmd.insert("rerank".into(), json!(true));
    if input.max_per_file.is_some() {
        let ping = js_order(ipc::send_until(&json!({"cmd": "ping"}), Some(65_000), Some(aborted)));
        if !response_ok(&ping)? {
            return Ok(ping);
        }
        if ping.get("capabilities").and_then(|c| c.get("perFileSearch")) != Some(&json!(1)) {
            return Ok(json!({"ok": false, "error": "unsupported per-file retrieval control", "hint": "run gmax watch restart with the updated CLI"}));
        }
    }
    Ok(js_order(ipc::send_until(&Value::Object(cmd), Some(65_000), Some(aborted))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn the_background_child_never_backgrounds_again() {
        assert!(should_background(true, None));
        assert!(!should_background(false, None));
        assert!(!should_background(true, Some(OsStr::new("1"))));
        assert!(should_background(true, Some(OsStr::new(""))));
    }

    #[test]
    fn idle_timeout_reads_the_override_else_30_minutes() {
        assert_eq!(idle_timeout(None), Duration::from_secs(30 * 60));
        assert_eq!(idle_timeout(Some("500")), Duration::from_millis(500));
        assert_eq!(idle_timeout(Some("999999999")), Duration::from_millis(999_999_999));
        for bad in ["", "0", "-5", "05", "1.5", " 500", "5e2", "1000000000", "+5"] {
            assert_eq!(idle_timeout(Some(bad)), Duration::from_secs(30 * 60), "{bad}");
        }
    }

    #[test]
    fn only_a_whole_positive_pid_is_ever_signalled() {
        assert_eq!(valid_pid(Some(&json!(1234))), Some(1234));
        assert_eq!(valid_pid(Some(&json!(1234.0))), Some(1234));
        assert_eq!(valid_pid(Some(&json!(i32::MAX))), Some(i32::MAX));
        for bad in [json!(0), json!(-1), json!(1.5), json!("1234"), json!([]), json!(true), json!(null), json!(2147483648i64), json!({})] {
            assert_eq!(valid_pid(Some(&bad)), None, "{bad}");
        }
        assert_eq!(valid_pid(None), None);
        assert!(!is_process_running(Some(&json!([]))));
        assert!(!is_process_running(Some(&json!(0))));
        assert!(!is_process_running(Some(&json!(-1))));
        assert_eq!(kill_term(Some(&json!([]))), Err("Error: kill EINVAL".into()));
        assert_eq!(kill_term(Some(&json!(0))), Err("Error: kill EINVAL".into()));
    }

    #[test]
    fn a_registry_node_throws_on_is_refused() {
        assert_eq!(parse_registry(None), Ok(vec![]));
        assert_eq!(parse_registry(Some("{nope")), Ok(vec![]));
        assert_eq!(parse_registry(Some("[]")), Ok(vec![]));
        assert_eq!(parse_registry(Some(r#"[{"pid":true},{}]"#)), Ok(vec![json!({"pid": true}), json!({})]));
        for bad in ["{}", "\"str\"", "5", "null", "[null]", "[5]", r#"[{"pid":1},"x"]"#, "[[]]"] {
            assert_eq!(parse_registry(Some(bad)), Err(()), "{bad}");
        }
    }
}
