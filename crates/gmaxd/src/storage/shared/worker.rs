//! Keep native runtimes, mappings and their background threads in one
//! process. Its death is the final barrier, even after a cancelled future.
use super::access::Access;
use super::database::{self, Workspace};
use super::layout::{Record, Store, entry};
use super::supervisor::connected;
use anyhow::{Context, Result, bail, ensure};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);
const DRAIN: Duration = Duration::from_secs(3);
const STARTUP: Duration = Duration::from_secs(60);

// Linux landlock.h, ABI 3 (TRUNCATE) or newer. Deny execution, special
// file creation and symlinks. Ordinary file writes, creation, removals and
// cross-directory renames are allowed only inside the pinned database.
fn restrict_writes(dir: &File) -> io::Result<()> {
    #[repr(C, packed)]
    struct Beneath { allowed: u64, parent: i32 }
    const EXECUTE: u64 = 1;
    const WRITE: u64 = 1 << 1;
    const REMOVE: u64 = (1 << 4) | (1 << 5);
    const MAKE_DIR_REG: u64 = (1 << 7) | (1 << 8);
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;
    let handled: u64 = EXECUTE | WRITE | (0x7ff << 4); // REMOVE_DIR through TRUNCATE
    let rule = Beneath {
        allowed: WRITE | REMOVE | MAKE_DIR_REG | REFER | TRUNCATE,
        parent: dir.as_raw_fd(),
    };
    // SAFETY: the v1 ruleset prefix is one u64. The path rule is packed as
    // in the Linux ABI. Unsupported rights fail creation, with no downgrade.
    unsafe {
        let fd = libc::syscall(libc::SYS_landlock_create_ruleset, &raw const handled, 8usize, 0u32);
        if fd < 0 { return Err(io::Error::last_os_error()) }
        let rules = File::from_raw_fd(fd as i32);
        if libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 1u32, &raw const rule, 0u32) != 0
            || libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0u32) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn isolate(store: &Store, workspace: &Workspace, controller: &UnixStream, peer: &UnixStream) -> Result<()> {
    let null = OpenOptions::new().read(true).write(true).open("/dev/null")?;
    let mut keep = workspace.descriptors().to_vec();
    keep.extend(store.descriptors());
    keep.extend([controller.as_raw_fd(), peer.as_raw_fd(), null.as_raw_fd()]);
    // Landlock does not revoke previously opened descriptors. Replace
    // inherited terminal and caller descriptors before loading engines.
    let mut replace = vec![0, 1, 2];
    for item in std::fs::read_dir("/proc/self/fd")? {
        let fd = item?.file_name().to_string_lossy().parse::<i32>()?;
        if fd > 2 && !keep.contains(&fd) { replace.push(fd) }
    }
    // SAFETY: single-threaded fork child, before starting any runtime.
    unsafe {
        for fd in replace {
            // The directory iterator's own descriptor has already closed.
            if libc::fcntl(fd, libc::F_GETFD) < 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::EBADF) { return Err(error.into()) }
                continue;
            }
            ensure!(libc::dup2(null.as_raw_fd(), fd) == fd);
        }
        libc::umask(0o077);
        ensure!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0);
        ensure!(libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0);
        ensure!(libc::fchdir(workspace.scratch.as_raw_fd()) == 0);
        for (name, _) in std::env::vars_os() {
            if name != "GMAX_DISK_CRITICAL_GB" { std::env::remove_var(name) }
        }
        for name in ["TMPDIR", "TMP", "TEMP", "HOME", "XDG_CACHE_HOME"] {
            std::env::set_var(name, entry(&workspace.scratch, "."));
        }
    }
    restrict_writes(&workspace.dir)?;
    Ok(())
}

struct Child {
    pid: libc::pid_t,
    channel: UnixStream,
    status: Option<i32>,
}

impl Child {
    fn exited(&mut self) -> io::Result<bool> {
        if self.status.is_some() { return Ok(true) }
        loop {
            let mut status = 0;
            // SAFETY: only poll the unreaped child from our own fork.
            let got = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
            if got == self.pid {
                self.status = Some(status);
                return Ok(true);
            }
            if got == 0 { return Ok(false) }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted { return Err(error) }
        }
    }

    fn drain(&mut self) -> Result<()> {
        // EOF revokes the worker's permit, including during startup. Never
        // signal a PID once waitpid has consumed its exit status.
        let _ = self.channel.shutdown(Shutdown::Write);
        let mut deadline = Instant::now() + DRAIN;
        let mut forced = false;
        while !self.exited()? {
            if Instant::now() >= deadline {
                ensure!(!forced, "Database worker did not exit.");
                // SAFETY: this PID is still our unreaped child.
                ensure!(unsafe { libc::kill(self.pid, libc::SIGKILL) } == 0);
                forced = true;
                deadline = Instant::now() + DRAIN;
            }
            std::thread::sleep(POLL);
        }
        let status = self.status.context("Database worker closure unconfirmed.")?;
        ensure!(!forced && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
            "Encrypted database worker failed or required forced shutdown.");
        Ok(())
    }

    fn monitor(
        &mut self, store: &Store, r: &Record, workspace: &Workspace,
        access: &Access<'_>, mut controller: &UnixStream,
    ) -> Result<()> {
        self.channel.set_nonblocking(true)?;
        let generation = r.generation.as_deref().context("Missing generation.")?;
        let deadline = Instant::now() + STARTUP;
        let mut ready = false;
        let mut next_check = Instant::now();
        loop {
            if !connected(controller) || store.requested(generation)? { return Ok(()) }
            if Instant::now() >= next_check {
                access.verify()?;
                workspace.check(store, r, ready)?;
                ensure!(crate::meta::store_mutation_denied_reason().is_none(), "Store mutations suspended.");
                next_check = Instant::now() + Duration::from_millis(500);
            }
            ensure!(!self.exited()?, "Encrypted database worker exited unexpectedly.");
            ensure!(ready || Instant::now() < deadline, "Encrypted database startup timed out.");
            let mut message = [0u8; 1];
            match self.channel.read(&mut message) {
                Ok(1) if !ready && message[0] == b'R' => {
                    workspace.publish(store, r, access)?;
                    ensure!(!self.exited()? && connected(&self.channel));
                    if !connected(controller) || store.requested(generation)? { return Ok(()) }
                    controller.write_all(b"D")?;
                    ready = true;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                _ => bail!("Database control connection lost."),
            }
            std::thread::sleep(POLL);
        }
    }
}

// If the kernel cannot confirm exit, leave the durable active record intact.
// Unwinding into session::close would risk key removal with a live worker.
// Parent death also kills the worker, whose inherited wrapper lock excludes
// recovery until the worker itself has exited.
impl Drop for Child {
    fn drop(&mut self) {
        if self.status.is_none() {
            eprintln!("Database drain unconfirmed. Recovery required. A key may still be present.");
            // SAFETY: supervisor-only fatal path. Do not run further destructors.
            unsafe { libc::_exit(1) }
        }
    }
}

pub(super) fn run(store: &Store, r: &Record, controller: &UnixStream) -> Result<()> {
    // SAFETY: LANDLOCK_CREATE_RULESET_VERSION takes a null attribute and zero size.
    let abi = unsafe {
        libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u8>(), 0usize, 1u32)
    };
    ensure!(abi >= 3, "Encrypted database sessions require Linux Landlock ABI 3 or newer.");
    let generation = r.generation.as_deref().context("Missing generation.")?;
    let connected_owner = || connected(controller);
    let access = Access::new(store, r, &connected_owner);
    let workspace = Workspace::prepare(store, r, &access).context("Encrypted database admission failed.")?;
    let (channel, peer) = UnixStream::pair()?;
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the supervisor has never started threads or initialized a
    // database. No runtime or database object crosses this fork.
    let pid = unsafe { libc::fork() };
    if pid < 0 { return Err(io::Error::last_os_error().into()) }
    if pid == 0 {
        drop(channel);
        // SAFETY: install parent-death handling before touching any database.
        unsafe {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 || libc::getppid() != parent {
                libc::_exit(1);
            }
        }
        let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            isolate(store, &workspace, controller, &peer)?;
            let live = || connected(&peer) && connected(controller) && matches!(store.requested(generation), Ok(false));
            database::serve(store, r, &workspace, &live, &peer)
        }));
        // SAFETY: never return into supervisor code, even after a panic.
        unsafe { libc::_exit(i32::from(!matches!(work, Ok(Ok(()))))) }
    }
    drop(peer);
    let mut child = Child { pid, channel, status: None };
    let result = child.monitor(store, r, &workspace, &access, controller);
    child.drain()?;
    // A clean worker may notice the same lock or controller EOF during a
    // supervisor check. Only a confirmed, normal exit can take this path.
    if result.is_err() && (!connected(controller) || store.requested(generation)?) {
        ensure!(&store.load()? == r, "Storage generation changed.");
        return Ok(());
    }
    result
}
