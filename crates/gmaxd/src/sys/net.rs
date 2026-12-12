//! TCP pieces `gmax serve` needs beyond the standard library: whether the
//! peer has closed, and waking a thread blocked in `accept`.

use std::net::{TcpListener, TcpStream};

/// The socket a connection's checks read, copied out of its stream.
#[cfg(unix)]
pub type Sock = std::os::fd::RawFd;
#[cfg(windows)]
pub type Sock = std::os::windows::io::RawSocket;

pub fn sock(stream: &TcpStream) -> Sock {
    #[cfg(unix)]
    {
        std::os::fd::AsRawFd::as_raw_fd(stream)
    }
    #[cfg(windows)]
    {
        std::os::windows::io::AsRawSocket::as_raw_socket(stream)
    }
}

/// Whether the client has closed its side: a non-blocking 1-byte peek
/// reads its end.
#[cfg(unix)]
pub fn peer_closed(fd: Sock) -> bool {
    let mut b = 0u8;
    // SAFETY: a non-blocking 1-byte peek on the connection's socket.
    let n = unsafe { libc::recv(fd, (&mut b as *mut u8).cast(), 1, libc::MSG_PEEK | libc::MSG_DONTWAIT) };
    n == 0
}

/// Windows has no `MSG_DONTWAIT`: the peek runs only once `WSAPoll` says
/// it will not block.
#[cfg(windows)]
pub fn peer_closed(s: Sock) -> bool {
    use windows_sys::Win32::Networking::WinSock::{MSG_PEEK, POLLRDNORM, WSAPOLLFD, WSAPoll, recv};
    let mut p = WSAPOLLFD { fd: s as usize, events: POLLRDNORM, revents: 0 };
    // SAFETY: one valid WSAPOLLFD, no wait.
    if unsafe { WSAPoll(&mut p, 1, 0) } <= 0 {
        return false;
    }
    let mut b = 0u8;
    // SAFETY: a 1-byte peek the poll says is ready.
    unsafe { recv(s as usize, &mut b, 1, MSG_PEEK) == 0 }
}

/// Wakes the thread in `accept` on another handle of `listener`, which
/// then sees the server stopping: `shutdown` makes `accept` fail on Unix;
/// Windows ignores it on a listening socket, so a connection arrives.
pub fn wake_accept(listener: &TcpListener) {
    #[cfg(unix)]
    // SAFETY: shutting the listening socket wakes the accept loop.
    unsafe {
        libc::shutdown(std::os::fd::AsRawFd::as_raw_fd(listener), libc::SHUT_RDWR);
    }
    #[cfg(windows)]
    if let Ok(addr) = listener.local_addr() {
        let _ = TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(1));
    }
}
