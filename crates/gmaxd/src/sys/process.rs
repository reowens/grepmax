//! Process ids, signals and child-process options, with Windows doing what
//! Node's `process.kill`, `process.ppid`, `process.on("SIGINT")` and
//! `spawn({ detached, windowsHide })` do there (libuv's `uv_kill`,
//! `uv_os_getppid` and process flags).

use std::io;
use std::process::Command;

#[cfg(unix)]
pub use libc::{SIGABRT, SIGINT, SIGKILL, SIGSEGV, SIGTERM};
#[cfg(windows)]
pub use libc::{SIGABRT, SIGINT, SIGSEGV, SIGTERM};
/// Node's number for SIGKILL on Windows, which the C runtime does not define.
#[cfg(windows)]
pub const SIGKILL: i32 = 9;

/// `kill(2)`: `Err` carries the errno, so `raw_os_error()` is `ESRCH` or
/// `EPERM` on both systems. On Windows, as libuv: signal 0 checks that the
/// process has not exited, and SIGTERM, SIGKILL and SIGINT terminate it.
#[cfg(unix)]
pub fn kill(pid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: kill(2) has no memory preconditions.
    if unsafe { libc::kill(pid, sig) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(windows)]
pub fn kill(pid: i32, sig: i32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_TERMINATE, TerminateProcess,
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let errno = |e: u32| match e {
        ERROR_INVALID_PARAMETER => io::Error::from_raw_os_error(libc::ESRCH),
        ERROR_ACCESS_DENIED => io::Error::from_raw_os_error(libc::EPERM),
        _ => io::Error::from_raw_os_error(e as i32),
    };
    if ![0, SIGINT, SIGTERM, SIGKILL].contains(&sig) {
        return Err(io::Error::from_raw_os_error(libc::ENOSYS));
    }
    // SAFETY: a handle this function opens and closes; the out pointer is a local.
    unsafe {
        let handle = if pid == 0 {
            GetCurrentProcess()
        } else {
            OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION | SYNCHRONIZE, 0, pid as u32)
        };
        if handle.is_null() {
            return Err(errno(GetLastError()));
        }
        let mut status = 0u32;
        let result = if sig == 0 {
            if GetExitCodeProcess(handle, &mut status) == 0 {
                Err(errno(GetLastError()))
            } else if status as i32 != STILL_ACTIVE {
                Err(io::Error::from_raw_os_error(libc::ESRCH))
            } else {
                Ok(())
            }
        } else if TerminateProcess(handle, 1) != 0 {
            Ok(())
        } else {
            let e = GetLastError();
            if e == ERROR_ACCESS_DENIED && GetExitCodeProcess(handle, &mut status) != 0 && status as i32 != STILL_ACTIVE {
                Err(io::Error::from_raw_os_error(libc::ESRCH))
            } else {
                Err(errno(e))
            }
        };
        CloseHandle(handle);
        result
    }
}

/// `kill` failed because no such process exists.
pub fn no_such_process(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ESRCH)
}

/// `process.ppid`.
#[cfg(unix)]
pub fn parent_pid() -> i32 {
    // SAFETY: getppid has no preconditions.
    unsafe { libc::getppid() }
}

/// `process.ppid`: the parent this process's snapshot entry names, or 0.
#[cfg(windows)]
pub fn parent_pid() -> i32 {
    let me = std::process::id();
    find_process(|pid, _| pid == me).map_or(0, |(_, ppid)| ppid as i32)
}

/// A process whose parent is `parent`, from a snapshot of all processes.
#[cfg(windows)]
pub fn child_of(parent: u32) -> Option<u32> {
    find_process(|_, ppid| ppid == parent).map(|(pid, _)| pid)
}

/// The first (pid, parent pid) in a process snapshot that `pick` accepts.
#[cfg(windows)]
fn find_process(pick: impl Fn(u32, u32) -> bool) -> Option<(u32, u32)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    // SAFETY: a snapshot handle this function opens and closes; `entry` is
    // a local with its size set, as Process32FirstW requires.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut entry) != 0;
        while more {
            if pick(entry.th32ProcessID, entry.th32ParentProcessID) {
                found = Some((entry.th32ProcessID, entry.th32ParentProcessID));
                break;
            }
            more = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// The signal that ended a child, if one did.
#[cfg(unix)]
pub fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

/// Never on Windows, where no signal ends a process.
#[cfg(windows)]
pub fn exit_signal(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

#[cfg(windows)]
fn detached_flags(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

/// `spawn({ detached: true })`: the child in its own session (`setsid`).
pub fn detach_session(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe and runs in the child before exec.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    detached_flags(cmd);
}

/// The child in a new process group of its own; on Windows, Node's
/// `detached`.
pub fn detach_group(cmd: &mut Command) {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(windows)]
    detached_flags(cmd);
}

/// Waits on the child in a thread of its own, as libuv reaps Node's exited
/// children, and gives its pid. A `-b` launcher exits at once; unreaped, it
/// stays a zombie of a long-lived caller (`add`, `mcp`), and the macOS
/// resource sample counts it with no footprint and refuses heavy work.
pub fn reap(mut child: std::process::Child) -> u32 {
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    pid
}

/// `spawn({ windowsHide: true })`: no console window for the child.
pub fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    let _ = cmd;
}

/// Both installed names select CLI mode, including npm's native symlinks.
pub fn named_gmax(argv0: impl AsRef<std::path::Path>) -> bool {
    let p = argv0.as_ref();
    #[cfg(unix)]
    {
        p.file_name().is_some_and(|n| n == "gmax" || n == "grepmax")
    }
    #[cfg(windows)]
    {
        p.file_stem().and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("gmax") || n.eq_ignore_ascii_case("grepmax"))
    }
}

/// This binary run as the `gmax` CLI: argv0 `gmax` on Unix, and on
/// Windows, where argv0 cannot be set, the `gmax` subcommand first unless
/// the file is itself named `gmax`.
pub fn gmax_cli(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(&exe);
    if let Some(payload) = crate::assets::current() {
        cmd.env("GMAX_PACKAGE_ROOT", &payload.root);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::arg0(&mut cmd, "gmax");
    #[cfg(windows)]
    if !named_gmax(exe.as_ref()) {
        cmd.arg("gmax");
    }
    cmd
}

/// Set on Windows for a binary named `gmax` that is to run as `gmaxd`.
#[cfg_attr(unix, allow(dead_code))]
pub const AS_GMAXD: &str = "GMAX_AS_GMAXD";

/// This binary run as `gmaxd`: argv0 `gmaxd` on Unix, and on Windows,
/// where argv0 cannot be set, `AS_GMAXD` in its environment when the file
/// is named `gmax`.
pub fn gmaxd(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(&exe);
    if let Some(payload) = crate::assets::current() {
        cmd.env("GMAX_PACKAGE_ROOT", &payload.root);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::arg0(&mut cmd, "gmaxd");
    #[cfg(windows)]
    if named_gmax(exe.as_ref()) {
        cmd.env(AS_GMAXD, "1");
    }
    cmd
}

/// `exec`: returns only with the error that kept the command from
/// replacing this process.
#[cfg(unix)]
pub fn exec(cmd: &mut Command) -> io::Error {
    std::os::unix::process::CommandExt::exec(cmd)
}

/// Windows has no exec: the child runs to its end, and this process exits
/// with its code.
#[cfg(windows)]
pub fn exec(cmd: &mut Command) -> io::Error {
    match cmd.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

/// SIGINT and SIGTERM listeners, registered when this is made; on Windows
/// Ctrl+C, the one Node raises SIGINT for (it never raises SIGTERM there).
/// Dropping it gives Ctrl+C its default action back on Windows.
pub struct Stop {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    int: tokio::signal::windows::CtrlC,
}

#[cfg(unix)]
impl Stop {
    /// Inside a Tokio runtime.
    pub fn new() -> io::Result<Stop> {
        use tokio::signal::unix::{SignalKind, signal};
        let (int, term) = (signal(SignalKind::interrupt()), signal(SignalKind::terminate()));
        Ok(Stop { int: int?, term: term? })
    }

    /// The next signal: SIGINT or SIGTERM.
    pub async fn recv(&mut self) -> i32 {
        tokio::select! {
            _ = self.int.recv() => SIGINT,
            _ = self.term.recv() => SIGTERM,
        }
    }
}

#[cfg(windows)]
impl Stop {
    /// Inside a Tokio runtime.
    pub fn new() -> io::Result<Stop> {
        Ok(Stop { int: tokio::signal::windows::ctrl_c()? })
    }

    /// The next Ctrl+C, as SIGINT.
    pub async fn recv(&mut self) -> i32 {
        self.int.recv().await;
        SIGINT
    }
}

/// Registers [`Stop`] before it returns, then on a thread of its own runs
/// `then` with the first signal. `false` when the listeners could not be
/// registered.
pub fn on_stop(then: impl FnOnce(i32) + Send + 'static) -> bool {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return false };
    let Ok(mut stop) = rt.block_on(async { Stop::new() }) else { return false };
    std::thread::spawn(move || {
        let fired = rt.block_on(stop.recv());
        drop(stop);
        then(fired);
    });
    true
}

/// Readline's Ctrl+Z: the process stops itself (SIGTSTP). Node's readline
/// ignores Ctrl+Z on Windows, so nothing asks for this there.
pub fn suspend_self() {
    // SAFETY: raise has no memory preconditions.
    #[cfg(unix)]
    unsafe {
        libc::raise(libc::SIGTSTP);
    }
}
