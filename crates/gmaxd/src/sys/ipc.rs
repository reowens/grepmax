//! The daemon socket. On Unix it is `daemon.sock`, a Unix domain socket, and
//! these are std's and tokio's own types. On Windows the transport is not
//! built yet: every connect fails as a missing pipe (`ENOENT`), so the CLI
//! answers as if no daemon runs, and every bind with `Unsupported`, so
//! `gmaxd` refuses to start. The Windows
//! types carry exactly the methods the callers use, so a named pipe
//! (`tokio::net::windows::named_pipe`) can take their place behind them.

#[cfg(unix)]
pub use std::os::unix::net::UnixStream as Stream;
#[cfg(unix)]
pub use tokio::net::{UnixListener as Listener, UnixStream as AsyncStream};

#[cfg(windows)]
pub use windows::{AsyncStream, Listener, Stream};

/// A connect with no daemon to answer: `ERROR_FILE_NOT_FOUND` on Windows,
/// as for a named pipe nobody created, which libuv and `errno_name` read as
/// `ENOENT`, so callers take Node's no-daemon paths.
#[cfg_attr(unix, allow(dead_code))]
pub fn no_daemon() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::ENOENT)
}

#[cfg(windows)]
mod windows {
    use std::convert::Infallible;
    use std::io;
    use std::path::Path;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use std::time::Duration;
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    fn not_yet() -> io::Error {
        io::Error::new(io::ErrorKind::Unsupported, "the daemon socket is not available on Windows yet")
    }

    /// The blocking client end.
    pub struct Stream(Infallible);

    impl Stream {
        pub fn connect<P: AsRef<Path>>(_path: P) -> io::Result<Self> {
            Err(super::no_daemon())
        }
        pub fn set_read_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            match self.0 {}
        }
        pub fn set_write_timeout(&self, _timeout: Option<Duration>) -> io::Result<()> {
            match self.0 {}
        }
    }

    impl io::Read for &Stream {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            match self.0 {}
        }
    }

    impl io::Write for &Stream {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            match self.0 {}
        }
        fn flush(&mut self) -> io::Result<()> {
            match self.0 {}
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
    pub struct AsyncStream(Infallible);

    impl AsyncStream {
        pub async fn connect<P: AsRef<Path>>(_path: P) -> io::Result<Self> {
            Err(super::no_daemon())
        }
        pub fn into_split(self) -> (AsyncStream, AsyncStream) {
            match self.0 {}
        }
    }

    impl AsyncRead for AsyncStream {
        fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            match self.0 {}
        }
    }

    impl AsyncWrite for AsyncStream {
        fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &[u8]) -> Poll<io::Result<usize>> {
            match self.0 {}
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.0 {}
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.0 {}
        }
    }

    /// The daemon's listener.
    pub struct Listener(Infallible);

    impl Listener {
        pub fn bind<P: AsRef<Path>>(_path: P) -> io::Result<Self> {
            Err(not_yet())
        }
        pub async fn accept(&self) -> io::Result<(AsyncStream, ())> {
            match self.0 {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_daemon_reads_as_enoent() {
        assert_eq!(crate::cli::ipc::errno_name(&super::no_daemon()), "ENOENT");
    }
}
