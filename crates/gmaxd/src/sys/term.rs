//! The terminal: whether a descriptor is one, its window size, raw mode
//! and stdin reads with a wait. On Windows, the console API in their place,
//! as libuv's TTY handles use it.

#[cfg(windows)]
use windows_sys::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows_sys::Win32::System::Console::*;

/// The console handle behind descriptor 0, 1 or 2.
#[cfg(windows)]
fn std_handle(fd: i32) -> Option<HANDLE> {
    let which = match fd {
        0 => STD_INPUT_HANDLE,
        1 => STD_OUTPUT_HANDLE,
        2 => STD_ERROR_HANDLE,
        _ => return None,
    };
    // SAFETY: GetStdHandle has no preconditions.
    let h = unsafe { GetStdHandle(which) };
    (!h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE).then_some(h)
}

#[cfg(windows)]
fn console_mode(h: HANDLE) -> Option<CONSOLE_MODE> {
    let mut mode = 0;
    // SAFETY: GetConsoleMode writes one CONSOLE_MODE.
    (unsafe { GetConsoleMode(h, &mut mode) } != 0).then_some(mode)
}

/// `isatty(fd)`.
#[cfg(unix)]
pub fn is_tty(fd: i32) -> bool {
    // SAFETY: isatty reads only the descriptor's state.
    unsafe { libc::isatty(fd) == 1 }
}

/// A console, not the CRT's `_isatty`, which is true for any character
/// device (`NUL` included) and returns a flag rather than 1.
#[cfg(windows)]
pub fn is_tty(fd: i32) -> bool {
    std_handle(fd).and_then(console_mode).is_some()
}

/// The window's `(columns, rows)` as `TIOCGWINSZ` reads it, 0 included.
#[cfg(unix)]
pub fn window_size(fd: i32) -> Option<(usize, usize)> {
    // SAFETY: TIOCGWINSZ only reads the descriptor's window size into `ws`.
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        (libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) == 0).then_some((ws.ws_col as usize, ws.ws_row as usize))
    }
}

/// The console window's size, as libuv's `uv_tty_get_winsize` reads it.
#[cfg(windows)]
pub fn window_size(fd: i32) -> Option<(usize, usize)> {
    let h = std_handle(fd)?;
    // SAFETY: GetConsoleScreenBufferInfo fills one CONSOLE_SCREEN_BUFFER_INFO.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    if unsafe { GetConsoleScreenBufferInfo(h, &mut info) } == 0 {
        return None;
    }
    let w = info.srWindow;
    Some(((w.Right - w.Left + 1).max(0) as usize, (w.Bottom - w.Top + 1).max(0) as usize))
}

/// Stdin in raw mode while a prompt reads keys, as `setRawMode(true)` sets
/// it (libuv's raw mode, output processing kept); restored on drop.
pub struct RawMode(#[cfg(unix)] Option<libc::termios>, #[cfg(windows)] Option<(HANDLE, CONSOLE_MODE, Option<(HANDLE, CONSOLE_MODE)>)>);

impl RawMode {
    #[cfg(unix)]
    pub fn enable() -> RawMode {
        if !is_tty(0) {
            return RawMode(None);
        }
        // SAFETY: tcgetattr fills a termios for a terminal fd.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
            return RawMode(None);
        }
        let mut raw = saved;
        raw.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        raw.c_oflag |= libc::ONLCR;
        raw.c_cflag |= libc::CS8;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;
        // SAFETY: a termios copied from tcgetattr.
        unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &raw) };
        RawMode(Some(saved))
    }

    /// No line editing, echo or Ctrl-C handling, and keys as the escape
    /// sequences a Unix terminal sends; stdout reads escape sequences too.
    #[cfg(windows)]
    pub fn enable() -> RawMode {
        let Some((input, saved)) = std_handle(0).and_then(|h| Some((h, console_mode(h)?))) else {
            return RawMode(None);
        };
        let raw = (saved & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT | ENABLE_PROCESSED_INPUT)) | ENABLE_VIRTUAL_TERMINAL_INPUT;
        // SAFETY: a mode on the console handle GetConsoleMode accepted.
        unsafe { SetConsoleMode(input, raw) };
        let output = std_handle(1).and_then(|h| Some((h, console_mode(h)?)));
        if let Some((h, mode)) = output {
            // SAFETY: as above, on stdout's console handle.
            unsafe { SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) };
        }
        RawMode(Some((input, saved, output)))
    }
}

impl Drop for RawMode {
    #[cfg(unix)]
    fn drop(&mut self) {
        if let Some(saved) = self.0 {
            // SAFETY: the termios tcgetattr gave.
            unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &saved) };
        }
    }

    #[cfg(windows)]
    fn drop(&mut self) {
        if let Some((input, saved, output)) = self.0 {
            // SAFETY: the modes GetConsoleMode gave, on their handles.
            unsafe { SetConsoleMode(input, saved) };
            if let Some((h, mode)) = output {
                unsafe { SetConsoleMode(h, mode) };
            }
        }
    }
}

/// `poll` on stdin for `ms` (0: now): 1 when it has bytes to read, 0 at
/// the timeout, -1 on an error.
#[cfg(unix)]
pub fn poll_stdin(ms: i32) -> i32 {
    let mut fd = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd.
    unsafe { libc::poll(&mut fd, 1, ms) }
}

/// A console signals for any input record, so records that bring no
/// character (key releases, focus, mouse, resizes) are read and dropped;
/// a pipe is asked for its byte count; anything else reads at once.
#[cfg(windows)]
pub fn poll_stdin(ms: i32) -> i32 {
    stdin_ready(ms) as i32
}

#[cfg(windows)]
fn stdin_ready(ms: i32) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_CHAR, FILE_TYPE_PIPE, GetFileType};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(h) = std_handle(0) else { return false };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms.max(0) as u64);
    let left = || deadline.saturating_duration_since(std::time::Instant::now()).as_millis() as u32;
    // SAFETY: GetFileType reads the handle's type.
    match unsafe { GetFileType(h) } {
        FILE_TYPE_CHAR if console_mode(h).is_some() => loop {
            // SAFETY: waits on the console input handle.
            if unsafe { WaitForSingleObject(h, left()) } != 0 {
                return false;
            }
            let mut rec: INPUT_RECORD = unsafe { std::mem::zeroed() };
            let mut n = 0;
            // SAFETY: room for one record.
            if unsafe { PeekConsoleInputW(h, &mut rec, 1, &mut n) } == 0 || n == 0 {
                return false;
            }
            // SAFETY: KeyEvent is the union's member when EventType is KEY_EVENT.
            if rec.EventType == KEY_EVENT as u16 && unsafe { rec.Event.KeyEvent.bKeyDown != 0 && rec.Event.KeyEvent.uChar.UnicodeChar != 0 } {
                return true;
            }
            // SAFETY: drops the record just peeked.
            unsafe { ReadConsoleInputW(h, &mut rec, 1, &mut n) };
        },
        FILE_TYPE_PIPE => loop {
            let mut avail = 0;
            // SAFETY: asks only for the byte count.
            let ok = unsafe { windows_sys::Win32::System::Pipes::PeekNamedPipe(h, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) };
            if ok == 0 || avail > 0 {
                // A closed pipe reads its end at once.
                return true;
            }
            if left() == 0 {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        },
        _ => true,
    }
}

/// One `read(0, buf)`: bytes read, 0 at the end, -1 on an error.
#[cfg(unix)]
pub fn read_stdin(buf: &mut [u8]) -> isize {
    // SAFETY: reads into a buffer of its length.
    unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) }
}

/// The standard library's stdin, which reads a console as UTF-8.
#[cfg(windows)]
pub fn read_stdin(buf: &mut [u8]) -> isize {
    use std::io::Read;
    match std::io::stdin().read(buf) {
        Ok(n) => n as isize,
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(_) => -1,
    }
}
