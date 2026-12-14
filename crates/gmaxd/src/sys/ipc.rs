//! The daemon socket. On Unix it is `daemon.sock` in the gmax home, a Unix
//! domain socket, and these are std's and tokio's own types. On Windows it
//! is a named pipe, `\\.\pipe\gmax-<16 hex>` named for the home
//! (`pipe_name`), so each store has its own, behind types with exactly the
//! methods the callers use. A missing pipe fails as `ENOENT` and a pipe with
//! no free instance as `ECONNREFUSED`, as libuv and `errno_name` read them,
//! so callers take Node's no-daemon paths unchanged. The pipe lets only
//! the user who made it open it (`owner_only_sddl`), as the Unix socket is
//! 0600.

use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Stream;
#[cfg(unix)]
pub use tokio::net::{UnixListener as Listener, UnixStream as AsyncStream};

#[cfg(windows)]
pub use windows::{AsyncStream, Listener, Stream};

/// The daemon's address in the gmax home `home`: `<home>/daemon.sock` on
/// Unix, the home's pipe on Windows.
pub fn address(home: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        home.join("daemon.sock")
    }
    #[cfg(windows)]
    {
        PathBuf::from(pipe_name(&home.to_string_lossy()))
    }
}

/// `address` for a home given as a string, joined as Node's `path.join`.
pub fn address_str(home: &str) -> String {
    #[cfg(unix)]
    {
        crate::walk::node_path::join(home, "daemon.sock")
    }
    #[cfg(windows)]
    {
        pipe_name(home)
    }
}

/// `\\.\pipe\gmax-` and the first 16 hex digits of the sha256 of the home
/// as Windows resolves it: absolute, `\` separators, no trailing separator
/// and lowercased, since Windows paths ignore case. Every spelling of one
/// home names one pipe.
#[cfg_attr(unix, allow(dead_code))]
pub fn pipe_name(home: &str) -> String {
    #[cfg(windows)]
    let home = std::path::absolute(home).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| home.to_string());
    let mut resolved = home.replace('/', "\\");
    if let Some(rest) = resolved.strip_prefix(r"\\?\UNC\") {
        resolved = format!(r"\\{rest}");
    } else if let Some(rest) = resolved.strip_prefix(r"\\?\") {
        resolved = rest.to_string();
    }
    while resolved.len() > 3 && resolved.ends_with('\\') {
        resolved.pop();
    }
    let digest = Sha256::digest(resolved.to_lowercase().as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!(r"\\.\pipe\gmax-{hex}")
}

/// A connect with no daemon to answer: `ENOENT`, which `errno_name` reads
/// as Node does, so callers take Node's no-daemon paths.
#[cfg_attr(unix, allow(dead_code))]
pub fn no_daemon() -> io::Error {
    io::Error::from_raw_os_error(libc::ENOENT)
}

/// A daemon that takes no connection now: `ECONNREFUSED`.
#[cfg_attr(unix, allow(dead_code))]
fn refused() -> io::Error {
    io::Error::from_raw_os_error(libc::ECONNREFUSED)
}

/// `probeDaemonSocket() === "absent"` for a connect's error: no socket, or
/// a refused connection. On Windows the errno codes do not decode to these
/// kinds, so the raw code is read too.
pub fn absent(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused)
        || matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ECONNREFUSED))
}

// Win32 error codes, here so the mapping is tested on every platform.
#[cfg_attr(unix, allow(dead_code))]
const ERROR_FILE_NOT_FOUND: i32 = 2;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_PATH_NOT_FOUND: i32 = 3;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_ACCESS_DENIED: i32 = 5;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_BROKEN_PIPE: i32 = 109;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_PIPE_BUSY: i32 = 231;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_NO_DATA: i32 = 232;
#[cfg_attr(unix, allow(dead_code))]
const ERROR_PIPE_NOT_CONNECTED: i32 = 233;

/// A pipe open's error as the errno the callers read: no pipe is `ENOENT`,
/// a pipe whose instances stayed busy is `ECONNREFUSED`, and a pipe this
/// user may not open is `EPERM`, as libuv reads `ERROR_ACCESS_DENIED`.
#[cfg_attr(unix, allow(dead_code))]
fn open_error(e: io::Error) -> io::Error {
    match e.raw_os_error() {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => no_daemon(),
        Some(ERROR_PIPE_BUSY) => refused(),
        Some(ERROR_ACCESS_DENIED) => io::Error::from_raw_os_error(libc::EPERM),
        _ => e,
    }
}

/// A write to a pipe the daemon closed is `EPIPE`, as libuv has it.
#[cfg_attr(unix, allow(dead_code))]
fn write_error(e: io::Error) -> io::Error {
    match e.raw_os_error() {
        Some(ERROR_BROKEN_PIPE | ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED) => io::Error::from_raw_os_error(libc::EPIPE),
        _ => e,
    }
}

/// A read from a pipe the daemon closed is the end of the stream.
#[cfg_attr(unix, allow(dead_code))]
fn closed(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED))
}

/// The first instance of a pipe another process already serves is
/// `ERROR_ACCESS_DENIED`: a daemon runs for this home.
#[cfg_attr(unix, allow(dead_code))]
fn bind_error(e: io::Error, name: &str) -> io::Error {
    match e.raw_os_error() {
        Some(ERROR_ACCESS_DENIED) => io::Error::new(io::ErrorKind::AddrInUse, format!("{name} is served by another process")),
        _ => e,
    }
}

/// The pipe's security descriptor: a protected DACL whose only entry gives
/// `sid`, the daemon's user, full access, so no other account can open it
/// and nothing inherited widens it.
#[cfg_attr(unix, allow(dead_code))]
fn owner_only_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;{sid})")
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf, ReadHalf, WriteHalf};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Pipes::{PeekNamedPipe, WaitNamedPipeW};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// How long a connect waits for a free instance before it is refused.
    /// The daemon keeps one listening and makes the next as it accepts, so
    /// a busy pipe frees within milliseconds; this stays well under the
    /// 400 ms the shortest caller allows for the whole exchange.
    const BUSY_WAIT: Duration = Duration::from_millis(100);
    /// How often a read with nothing to read checks again.
    const READ_POLL: Duration = Duration::from_millis(2);

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    /// Opens the pipe, waiting out `BUSY_WAIT` for a free instance.
    fn open(path: &Path) -> io::Result<File> {
        let deadline = Instant::now() + BUSY_WAIT;
        loop {
            match std::fs::OpenOptions::new().read(true).write(true).open(path) {
                Ok(file) => return Ok(file),
                Err(e) if e.raw_os_error() == Some(super::ERROR_PIPE_BUSY) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(super::open_error(e));
                    }
                    // SAFETY: a NUL-terminated wide path that outlives the call.
                    unsafe { WaitNamedPipeW(wide(path).as_ptr(), left.as_millis().max(1) as u32) };
                }
                Err(e) => return Err(super::open_error(e)),
            }
        }
    }

    /// The blocking client end. A read waits only as long as the read
    /// timeout, polling the pipe for data, as `SO_RCVTIMEO` bounds a Unix
    /// socket's read; a timeout is `WouldBlock`, as there.
    pub struct Stream {
        pipe: File,
        read_timeout: Mutex<Option<Duration>>,
    }

    impl Stream {
        pub fn connect<P: AsRef<Path>>(path: P) -> io::Result<Self> {
            Ok(Stream { pipe: open(path.as_ref())?, read_timeout: Mutex::new(None) })
        }
        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            *self.read_timeout.lock().unwrap_or_else(|e| e.into_inner()) = timeout;
            Ok(())
        }
        /// Writes go to the pipe's buffer and the daemon reads every line it
        /// is sent, so a write does not wait on it.
        pub fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            Ok(())
        }
        fn available(&self) -> io::Result<u32> {
            let mut avail = 0u32;
            // SAFETY: a live pipe handle; only the byte count is asked for.
            let ok = unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle() as HANDLE,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut avail,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(avail) }
        }
    }

    impl io::Read for &Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let timeout = *self.read_timeout.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = timeout.map(|t| Instant::now() + t);
            loop {
                match self.available() {
                    Ok(0) => {}
                    Ok(_) => {
                        return match (&self.pipe).read(buf) {
                            Err(e) if super::closed(&e) => Ok(0),
                            r => r,
                        };
                    }
                    Err(e) if super::closed(&e) => return Ok(0),
                    Err(e) => return Err(e),
                }
                let wait = match deadline {
                    Some(d) => {
                        let left = d.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return Err(io::Error::from(io::ErrorKind::WouldBlock));
                        }
                        left.min(READ_POLL)
                    }
                    None => READ_POLL,
                };
                std::thread::sleep(wait);
            }
        }
    }

    impl io::Write for &Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&self.pipe).write(buf).map_err(super::write_error)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&*self).read(buf)
        }
    }

    impl io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&*self).write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            (&*self).flush()
        }
    }

    /// The async end: a client connection, or one the daemon accepted.
    pub enum AsyncStream {
        Client(NamedPipeClient),
        Server(NamedPipeServer),
    }

    impl AsyncStream {
        pub async fn connect<P: AsRef<Path>>(path: P) -> io::Result<Self> {
            let path = path.as_ref();
            let deadline = Instant::now() + BUSY_WAIT;
            loop {
                match ClientOptions::new().open(path) {
                    Ok(c) => return Ok(AsyncStream::Client(c)),
                    Err(e) if e.raw_os_error() == Some(super::ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(e) => return Err(super::open_error(e)),
                }
            }
        }
        pub fn into_split(self) -> (ReadHalf<AsyncStream>, WriteHalf<AsyncStream>) {
            tokio::io::split(self)
        }
    }

    impl AsyncRead for AsyncStream {
        fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                AsyncStream::Client(c) => Pin::new(c).poll_read(cx, buf),
                AsyncStream::Server(s) => Pin::new(s).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for AsyncStream {
        fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                AsyncStream::Client(c) => Pin::new(c).poll_write(cx, buf),
                AsyncStream::Server(s) => Pin::new(s).poll_write(cx, buf),
            }
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                AsyncStream::Client(c) => Pin::new(c).poll_flush(cx),
                AsyncStream::Server(s) => Pin::new(s).poll_flush(cx),
            }
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                AsyncStream::Client(c) => Pin::new(c).poll_shutdown(cx),
                AsyncStream::Server(s) => Pin::new(s).poll_shutdown(cx),
            }
        }
    }

    /// This process's user as a SID string (`S-1-5-21-...`).
    fn user_sid() -> io::Result<String> {
        // SAFETY: a token handle this function opens and closes; the token
        // information goes into a buffer of the size Windows asked for,
        // 8-byte aligned for `TOKEN_USER`; the SID string is freed once copied.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut len = 0u32;
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
            let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
            let err = io::Error::last_os_error();
            CloseHandle(token);
            if ok == 0 {
                return Err(err);
            }
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut text: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let n = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// The owner-only security descriptor every instance of the pipe is
    /// made with, freed with the listener.
    struct OwnerOnly(PSECURITY_DESCRIPTOR);

    // SAFETY: the descriptor is written once, in `new`, and after that only
    // read by CreateNamedPipeW, from whichever thread makes an instance.
    unsafe impl Send for OwnerOnly {}
    unsafe impl Sync for OwnerOnly {}

    impl OwnerOnly {
        fn new() -> io::Result<Self> {
            let sddl: Vec<u16> = super::owner_only_sddl(&user_sid()?).encode_utf16().chain(Some(0)).collect();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: a NUL-terminated wide string and an out pointer to a local.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
            };
            if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(OwnerOnly(sd)) }
        }

        fn create(&self, options: &ServerOptions, name: &OsString) -> io::Result<NamedPipeServer> {
            let mut attrs = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            };
            // SAFETY: `attrs` is a valid SECURITY_ATTRIBUTES for the call, and
            // its descriptor lives as long as `self`.
            unsafe { options.create_with_security_attributes_raw(name, (&raw mut attrs).cast()) }
        }
    }

    impl Drop for OwnerOnly {
        fn drop(&mut self) {
            // SAFETY: the descriptor ConvertStringSecurityDescriptorToSecurityDescriptorW
            // allocated, freed once.
            unsafe { LocalFree(self.0) };
        }
    }

    /// The daemon's listener: the instance waiting for the next client. It
    /// lives here, not in `accept`'s future, so an `accept` that loses a
    /// `select!` keeps its place, and the next instance is made before a
    /// connected one is handed out, so a client never finds the pipe gone.
    /// Every instance is owner-only; a descriptor that cannot be built
    /// fails the bind rather than fall back to Windows' default.
    pub struct Listener {
        name: OsString,
        security: OwnerOnly,
        next: tokio::sync::Mutex<NamedPipeServer>,
    }

    impl Listener {
        /// The first instance of the home's pipe; another process serving
        /// it is `AddrInUse`.
        pub fn bind<P: AsRef<Path>>(path: P) -> io::Result<Self> {
            let name = path.as_ref().as_os_str().to_owned();
            let security = OwnerOnly::new()?;
            let first = security
                .create(ServerOptions::new().first_pipe_instance(true), &name)
                .map_err(|e| super::bind_error(e, &path.as_ref().display().to_string()))?;
            Ok(Listener { name, security, next: tokio::sync::Mutex::new(first) })
        }
        pub async fn accept(&self) -> io::Result<(AsyncStream, ())> {
            let mut next = self.next.lock().await;
            next.connect().await?;
            let fresh = self.security.create(&ServerOptions::new(), &self.name)?;
            Ok((AsyncStream::Server(std::mem::replace(&mut *next, fresh)), ()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(e: &io::Error) -> String {
        crate::cli::ipc::errno_name(e)
    }

    #[test]
    fn no_daemon_reads_as_enoent() {
        assert_eq!(code(&no_daemon()), "ENOENT");
    }

    #[test]
    fn pipe_name_is_the_homes_hash() {
        let name = pipe_name(r"C:\Users\ana\.gmax");
        let hex: String = Sha256::digest(r"c:\users\ana\.gmax".as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
        assert_eq!(name, format!(r"\\.\pipe\gmax-{hex}"));
        assert_eq!(hex.len(), 16);
        assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    }

    #[test]
    fn every_spelling_of_a_home_names_one_pipe() {
        let name = pipe_name(r"C:\Users\ana\.gmax");
        for spelling in [r"C:\Users\ana\.gmax\", "C:/Users/ana/.gmax", "c:/users/ANA/.gmax/", r"\\?\C:\Users\ana\.gmax"] {
            assert_eq!(pipe_name(spelling), name, "{spelling}");
        }
        assert_ne!(pipe_name(r"C:\Users\ana\.gmax\stores\usb"), name);
        assert_eq!(pipe_name(r"\\?\UNC\host\share\.gmax"), pipe_name(r"\\host\share\.gmax"));
        assert_eq!(pipe_name(r"D:\"), pipe_name("D:/"));
    }

    #[test]
    fn open_errors_read_as_no_daemon_or_refused() {
        let os = io::Error::from_raw_os_error;
        assert_eq!(code(&open_error(os(ERROR_FILE_NOT_FOUND))), "ENOENT");
        assert_eq!(code(&open_error(os(ERROR_PATH_NOT_FOUND))), "ENOENT");
        assert_eq!(code(&open_error(os(ERROR_PIPE_BUSY))), "ECONNREFUSED");
        assert!(absent(&open_error(os(ERROR_FILE_NOT_FOUND))));
        assert!(absent(&open_error(os(ERROR_PIPE_BUSY))));
        assert_eq!(code(&open_error(os(ERROR_ACCESS_DENIED))), "EPERM");
        assert!(!absent(&open_error(os(ERROR_ACCESS_DENIED))));
    }

    #[test]
    fn the_pipe_admits_only_its_user() {
        assert_eq!(owner_only_sddl("S-1-5-21-1-2-3-1001"), "D:P(A;;GA;;;S-1-5-21-1-2-3-1001)");
    }

    #[test]
    fn a_closed_pipe_is_epipe_to_a_writer_and_the_end_to_a_reader() {
        let os = io::Error::from_raw_os_error;
        for c in [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED] {
            assert_eq!(code(&write_error(os(c))), "EPIPE");
        }
        assert!(closed(&os(ERROR_BROKEN_PIPE)));
        assert!(!closed(&os(ERROR_PIPE_BUSY)));
        assert_eq!(bind_error(os(ERROR_ACCESS_DENIED), "p").kind(), io::ErrorKind::AddrInUse);
        assert_eq!(bind_error(os(ERROR_PIPE_BUSY), "p").raw_os_error(), Some(ERROR_PIPE_BUSY));
    }
}
