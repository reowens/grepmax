//! Process titles as Node sets `process.title` (libuv's
//! `uv_set_process_title`), so the resource ledger's `ps -axo comm=` sees
//! `gmax`, `gmax-mcp` and `gmax-daemon` as it sees Node's processes.
//!
//! - Linux: `prctl(PR_SET_NAME)` on the calling thread, which is what
//!   `/proc/<pid>/comm` and `ps -o comm=` show for the main thread (15
//!   bytes). libuv also writes the title over the argv strings, which
//!   changes `/proc/<pid>/cmdline`; that is not done here, since Rust's
//!   `std::env::args()` reads those strings on Linux and the harnesses find
//!   their daemons by command line.
//! - macOS: `ps -o comm=` shows argv[0] as the kernel reads it from the
//!   process's argv strings, so the title is written over them as libuv
//!   writes it (capacity from argv[0] to the end of the last argument,
//!   truncated to fit, the rest zeroed). The argv array is first pointed
//!   at a copy (`_NSGetArgv`), which `std::env::args()` reads on every call,
//!   so it still answers the command line. The main thread is named too.
//! - Windows: nothing (Node sets the console title there).
//!
//! Call it on the main thread before other threads start.

/// The argv strings' memory: where it starts and how many bytes it holds.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy)]
struct Area {
    start: usize,
    cap: usize,
}

/// `uv_setup_args`: the area from `argv[0]` to the end of `argv[argc-1]`,
/// and a heap copy of the array and its strings for the caller to use.
///
/// # Safety
/// `argv` holds `argc` valid NUL-terminated strings, laid out in one area.
#[cfg(any(target_os = "macos", test))]
unsafe fn setup_args(argc: usize, argv: *const *mut libc::c_char) -> Option<(Area, &'static mut [*mut libc::c_char])> {
    if argc == 0 || argv.is_null() {
        return None;
    }
    let first = unsafe { *argv };
    let last = unsafe { *argv.add(argc - 1) };
    if first.is_null() || last.is_null() {
        return None;
    }
    let end = last as usize + unsafe { libc::strlen(last) } + 1;
    let copy: Vec<*mut libc::c_char> = (0..argc)
        .map(|i| unsafe { std::ffi::CStr::from_ptr(*argv.add(i)) }.to_owned().into_raw())
        .chain(std::iter::once(std::ptr::null_mut()))
        .collect();
    Some((Area { start: first as usize, cap: end.saturating_sub(first as usize) }, Box::leak(copy.into_boxed_slice())))
}

/// `uv_set_process_title`'s write: the title cut to `cap - 1` bytes, then
/// zeros to the end of the area. Returns the bytes written.
#[cfg(any(target_os = "macos", test))]
fn write_title(area: &mut [u8], title: &str) -> usize {
    let Some(room) = area.len().checked_sub(1) else { return 0 };
    let len = title.len().min(room);
    area[..len].copy_from_slice(&title.as_bytes()[..len]);
    area[len..].fill(0);
    len
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn _NSGetArgc() -> *mut libc::c_int;
    fn _NSGetArgv() -> *mut *mut *mut libc::c_char;
}

#[cfg(target_os = "macos")]
fn area() -> Option<Area> {
    static AREA: std::sync::OnceLock<Option<Area>> = std::sync::OnceLock::new();
    *AREA.get_or_init(|| unsafe {
        let argc = usize::try_from(*_NSGetArgc()).ok()?;
        let (area, copy) = setup_args(argc, *_NSGetArgv())?;
        *_NSGetArgv() = copy.as_mut_ptr();
        Some(area)
    })
}

/// `process.title = title`.
pub fn set(title: &str) {
    if title.contains('\0') {
        return;
    }
    #[cfg(target_os = "linux")]
    if let Ok(name) = std::ffi::CString::new(title) {
        unsafe { libc::prctl(libc::PR_SET_NAME, name.as_ptr()) };
    }
    #[cfg(target_os = "macos")]
    if let Some(area) = area() {
        let bytes = unsafe { std::slice::from_raw_parts_mut(area.start as *mut u8, area.cap) };
        let len = write_title(bytes, title);
        if let Ok(name) = std::ffi::CString::new(&title.as_bytes()[..len]) {
            unsafe { libc::pthread_setname_np(name.as_ptr()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_is_cut_to_the_area_and_the_rest_zeroed() {
        let mut area = *b"gmaxd\0serve\0--control\x001\0";
        assert_eq!(write_title(&mut area, "gmax-daemon"), 11);
        assert_eq!(&area[..12], b"gmax-daemon\0");
        assert!(area[11..].iter().all(|b| *b == 0));
        let mut small = *b"gmaxd\0";
        assert_eq!(write_title(&mut small, "gmax-daemon"), 5);
        assert_eq!(&small, b"gmax-\0");
        assert_eq!(write_title(&mut [], "gmax"), 0);
    }

    #[test]
    fn setup_copies_the_strings_and_measures_their_area() {
        let mut block = *b"/usr/local/bin/gmax\0mcp\0";
        let base = block.as_mut_ptr() as *mut libc::c_char;
        let argv = [base, unsafe { base.add(20) }];
        let (area, copy) = unsafe { setup_args(2, argv.as_ptr()) }.unwrap();
        assert_eq!((area.start, area.cap), (base as usize, 24));
        let bytes = unsafe { std::slice::from_raw_parts_mut(area.start as *mut u8, area.cap) };
        write_title(bytes, "gmax-mcp");
        assert_eq!(&block[..9], b"gmax-mcp\0");
        let read = |p: *mut libc::c_char| unsafe { std::ffi::CStr::from_ptr(p) }.to_str().unwrap().to_string();
        assert_eq!((read(copy[0]), read(copy[1]), copy[2].is_null()), ("/usr/local/bin/gmax".into(), "mcp".into(), true));
        assert!(unsafe { setup_args(0, argv.as_ptr()) }.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_names_the_calling_thread_and_leaves_the_command_line() {
        std::thread::spawn(|| {
            let cmdline = std::fs::read("/proc/thread-self/cmdline").unwrap();
            set("gmax-test");
            assert_eq!(std::fs::read_to_string("/proc/thread-self/comm").unwrap(), "gmax-test\n");
            assert_eq!(std::fs::read("/proc/thread-self/cmdline").unwrap(), cmdline);
        })
        .join()
        .unwrap();
    }
}
