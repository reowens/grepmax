//! Only called before the native CLI starts threads. The original process
//! controls the foreground session. The child owns the tool and key removal.
use super::layout::{Record, Store};
use anyhow::{Result, bail, ensure};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Terminal {
    tty: File,
    saved: libc::termios,
    tool: PathBuf,
}

impl Terminal {
    pub fn open() -> Result<Self> {
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        let mut saved = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes the buffer on success.
        let saved = unsafe {
            ensure!(libc::tcgetpgrp(tty.as_raw_fd()) == libc::getpgrp());
            ensure!(libc::tcgetattr(tty.as_raw_fd(), saved.as_mut_ptr()) == 0);
            saved.assume_init()
        };
        let tool = super::super::preflight::linux::tool().ok_or_else(|| anyhow::anyhow!("No trusted fscrypt executable."))?;
        Ok(Self { tty, saved, tool })
    }

    fn restore(&self) {
        // SAFETY: the saved terminal settings came from this descriptor.
        unsafe { libc::tcsetattr(self.tty.as_raw_fd(), libc::TCSAFLUSH, &self.saved); }
    }
}

pub struct Supervisor<'a> {
    terminal: &'a Terminal,
    peer: UnixStream,
}

pub(super) fn connected(peer: &UnixStream) -> bool {
    let mut byte = [0u8; 1];
    // SAFETY: a single-byte buffer and a live, private socket. No
    // controller input is expected. EOF or any error cancels the session.
    let n = unsafe { libc::recv(peer.as_raw_fd(), byte.as_mut_ptr().cast(), 1, libc::MSG_DONTWAIT) };
    n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock
}

impl Supervisor<'_> {
    pub fn tool(&self, store: &Store, home: &File, encrypt: bool, generation: &str) -> Result<()> {
        ensure!(connected(&self.peer) && !store.requested(generation)?);
        let term = self.terminal;
        let fd = term.tty.as_raw_fd();
        let mut quiet = term.saved;
        quiet.c_lflag &= !(libc::ECHO | libc::ECHONL);
        // SAFETY: use a connected foreground terminal, with echo disabled
        // before our prompt. Only fscrypt reads the passphrase.
        unsafe {
            ensure!(libc::tcgetpgrp(fd) == libc::getpgrp());
            ensure!(libc::tcsetattr(fd, libc::TCSAFLUSH, &quiet) == 0);
        }
        let result = self.invoke(store, home, encrypt, generation);
        term.restore();
        result
    }

    fn invoke(&self, store: &Store, home: &File, encrypt: bool, generation: &str) -> Result<()> {
        let mut tty = &self.terminal.tty;
        let mut cmd = Command::new(&self.terminal.tool);
        if encrypt {
            cmd.args(["encrypt", ".", "--quiet", "--source=custom_passphrase", "--no-recovery"])
                .arg(format!("--name=gmax-{}", store.id));
            write!(tty, "New custom passphrase for {} (no recovery copy): ", store.id)?;
        } else {
            cmd.args(["unlock", ".", "--quiet"]);
            write!(tty, "Unlock {} with its custom passphrase: ", store.id)?;
        }
        cmd.env_clear().env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .current_dir(format!("/proc/self/fd/{}", home.as_raw_fd()))
            .stdin(tty.try_clone()?).stdout(Stdio::null()).stderr(Stdio::null());
        let guard = std::process::id() as libc::pid_t;
        let lease = store.wrapper.as_raw_fd();
        // SAFETY: only async-signal-safe Linux operations between fork and
        // exec. The tool retains the wrapper lock until it actually exits,
        // even if the supervisor dies during a key operation.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0
                    || libc::getppid() != guard || libc::fcntl(lease, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    writeln!(tty)?;
                    ensure!(status.success(), "fscrypt failed or was cancelled.");
                    return Ok(());
                }
                Ok(None) if connected(&self.peer) && matches!(store.requested(generation), Ok(false)) => {
                    std::thread::sleep(Duration::from_millis(75));
                }
                _ => {
                    let _ = child.kill();
                    child.wait()?;
                    bail!("Opening cancelled.");
                }
            }
        }
    }

    pub fn verify(&self, store: &Store, record: &Record) -> Result<()> {
        super::access::Access::new(store, record, &|| connected(&self.peer)).verify()
    }

    pub fn hold(&mut self, store: &Store, active: &Record, database: bool) -> Result<()> {
        let generation = active.generation.as_deref().expect("validated active record");
        self.verify(store, active)?;
        if database {
            self.peer.write_all(b"P")?;
            return super::worker::run(store, active, &self.peer);
        }
        self.peer.write_all(b"1")?;
        let mut checked = Instant::now();
        while connected(&self.peer) && !store.requested(generation)? {
            std::thread::sleep(Duration::from_millis(150));
            if checked.elapsed() >= Duration::from_secs(1) {
                if let Err(e) = self.verify(store, active) {
                    if !connected(&self.peer) || store.requested(generation)? { break }
                    return Err(e);
                }
                checked = Instant::now();
            }
        }
        Ok(())
    }
}

fn foreground(terminal: &Terminal, mut peer: UnixStream) -> io::Result<()> {
    let mut message = [0u8; 1];
    // No terminal reads while fscrypt owns the prompt.
    if peer.read(&mut message)? == 0 { return Ok(()) }
    match message[0] {
        b'P' => writeln!(&terminal.tty, "Opening encrypted databases. Press Enter to cancel.")?,
        b'1' => writeln!(&terminal.tty, "Shared home unlocked for provider inspection only. Press Enter to lock.")?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    }
    let mut fds = [peer.as_raw_fd(), terminal.tty.as_raw_fd()].map(|fd| libc::pollfd {
        fd, events: libc::POLLIN, revents: 0,
    });
    loop {
        // SAFETY: both poll entries remain live for this call.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if fds[1].revents != 0 || fds[0].revents != libc::POLLIN || message[0] != b'P' { break }
        if peer.read(&mut message)? == 0 || message[0] != b'D' { break }
        writeln!(&terminal.tty, "Encrypted databases open in the supervised session. Press Enter to lock.")?;
    }
    // Dropping our endpoint also cancels the session on terminal hangup.
    Ok(())
}

pub fn supervise(store: &Store, terminal: Terminal, create: bool, database: bool) -> Result<()> {
    let (controller, peer) = UnixStream::pair()?;
    // SAFETY: the early CLI dispatch is single threaded. There is no Tokio
    // runtime, database, logger, or worker pool. Both endpoints are CLOEXEC.
    let pid = unsafe { libc::fork() };
    if pid < 0 { return Err(io::Error::last_os_error().into()) }
    if pid == 0 {
        drop(controller);
        // SAFETY: terminal signals terminate the controller. The supervisor
        // must stay alive long enough to reap fscrypt and remove its key.
        unsafe {
            for sig in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM, libc::SIGQUIT, libc::SIGTTOU] {
                libc::signal(sig, libc::SIG_IGN);
            }
        }
        let mut guard = Supervisor { terminal: &terminal, peer };
        let result = super::session(store, &mut guard, create, database);
        terminal.restore();
        if let Err(ref e) = result { eprintln!("gmax storage: {e}"); }
        // SAFETY: no other cleanup is needed and parent buffers must not flush.
        unsafe { libc::_exit(i32::from(result.is_err())) }
    }
    drop(peer);
    let input = foreground(&terminal, controller);
    let mut status = 0;
    loop {
        // SAFETY: only wait for our specific supervisor, with writable status.
        if unsafe { libc::waitpid(pid, &mut status, 0) } == pid { break }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted { terminal.restore(); return Err(e.into()) }
    }
    terminal.restore();
    if !libc::WIFEXITED(status) {
        // Both processes hold the same advisory lock. An interrupted
        // opening remains recorded even if emergency closure is impossible.
        bail!("Supervisor interrupted. Recovery required. A key may still be present.");
    }
    ensure!(libc::WEXITSTATUS(status) == 0, "Storage operation failed. Check storage status before retrying.");
    input?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_exit_or_unexpected_input_cancels_the_session() {
        let (controller, peer) = UnixStream::pair().unwrap();
        assert!(connected(&peer));
        drop(controller);
        assert!(!connected(&peer));
        let (mut controller, peer) = UnixStream::pair().unwrap();
        controller.write_all(b"x").unwrap();
        assert!(!connected(&peer));
    }
}
