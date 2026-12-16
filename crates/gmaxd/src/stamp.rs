//! `installTimestampedOutput` (`src/lib/utils/logger.ts`): `serve` stamps
//! every stdout and stderr line with the local time, `2026-07-06T21:33:26 `,
//! as Node's daemon does from the moment `watch --daemon` installs it. Each
//! stream keeps whether it is at a line start, so a line written in parts is
//! stamped once; blank lines stay unstamped (`stampLines`).
//!
//! `println!` and `eprintln!` are redefined at the crate root to come here;
//! off `serve` they print as std's do, so tests still capture them.

use std::fmt::Arguments;
use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ON: AtomicBool = AtomicBool::new(false);
/// `state.atLineStart` for stdout and stderr.
static OUT: Mutex<bool> = Mutex::new(true);
static ERR: Mutex<bool> = Mutex::new(true);

/// `installTimestampedOutput()`.
pub fn install() {
    unsafe extern "C" {
        #[cfg_attr(windows, link_name = "_tzset")]
        fn tzset();
    }
    unsafe { tzset() };
    ON.store(true, Ordering::SeqCst);
}

/// Local time, `YYYY-MM-DDTHH:MM:SS`.
fn timestamp() -> String {
    let Some(tm) = crate::sys::host::local_now() else {
        return "1970-01-01T00:00:00".into();
    };
    format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// `stampLines(text, state)`.
pub fn stamp_lines(text: &str, at_line_start: &mut bool, stamp: &str) -> String {
    let mut out = String::with_capacity(text.len() + 24);
    let mut rest = text;
    while !rest.is_empty() {
        let (line, ended) = match rest.find('\n') {
            Some(i) => (&rest[..=i], true),
            None => (rest, false),
        };
        if *at_line_start && line != "\n" {
            out.push_str(stamp);
            out.push(' ');
        }
        out.push_str(line);
        *at_line_start = ended;
        rest = &rest[line.len()..];
    }
    out
}

fn write(state: &Mutex<bool>, text: String, err: bool) {
    let mut at = state.lock().unwrap_or_else(|e| e.into_inner());
    let out = stamp_lines(&text, &mut at, &timestamp());
    if err {
        let mut s = std::io::stderr().lock();
        let _ = s.write_all(out.as_bytes());
    } else {
        let mut s = std::io::stdout().lock();
        let _ = s.write_all(out.as_bytes());
        let _ = s.flush();
    }
}

pub fn out(args: Arguments) {
    if ON.load(Ordering::Relaxed) {
        write(&OUT, format!("{args}\n"), false);
    } else {
        ::std::println!("{args}");
    }
}

pub fn err(args: Arguments) {
    if ON.load(Ordering::Relaxed) {
        write(&ERR, format!("{args}\n"), true);
    } else {
        ::std::eprintln!("{args}");
    }
}

/// Keep the normal slow-step log and use stderr for opt-in benchmark timings.
pub struct Stages {
    name: &'static str,
    at: Instant,
    started: Instant,
    benchmark: bool,
}

impl Stages {
    pub fn start(name: &'static str) -> Self {
        let started = Instant::now();
        let benchmark = std::env::var_os("GMAX_BENCH_TIMING").is_some_and(|v| v == "1");
        Self { name, at: started, started, benchmark }
    }

    pub fn mark(&mut self, name: &'static str) {
        self.log_step(self.at.elapsed());
        self.name = name;
        self.at = Instant::now();
    }

    pub fn finish(self) {
        let now = Instant::now();
        self.log_step(now - self.at);
        if self.benchmark {
            log_shutdown_timing("total", now - self.started);
        }
    }

    fn log_step(&self, elapsed: Duration) {
        if elapsed >= Duration::from_secs(1) {
            println!("[daemon] shutdown step {} took {:.1}s", self.name, elapsed.as_secs_f64());
        }
        if self.benchmark {
            log_shutdown_timing(self.name, elapsed);
        }
    }
}

fn log_shutdown_timing(name: &str, elapsed: Duration) {
    eprintln!("[gmaxd] bench shutdown {name}: {:.3} ms", elapsed.as_secs_f64() * 1000.0);
}

#[cfg(test)]
mod tests {
    use super::stamp_lines;

    #[test]
    fn each_line_is_stamped_once_and_blank_lines_are_not() {
        let mut at = true;
        assert_eq!(stamp_lines("a\nb\n", &mut at, "T"), "T a\nT b\n");
        assert!(at);
        assert_eq!(stamp_lines("\n", &mut at, "T"), "\n");
        assert_eq!(stamp_lines("part", &mut at, "T"), "T part");
        assert!(!at);
        assert_eq!(stamp_lines(" rest\nnext\n", &mut at, "T"), " rest\nT next\n");
        assert_eq!(stamp_lines("x\n\ny\n", &mut at, "T"), "T x\n\nT y\n");
    }

    #[test]
    fn the_stamp_has_node_s_shape() {
        let t = super::timestamp();
        assert_eq!(t.len(), 19);
        assert_eq!(&t[4..5], "-");
        assert_eq!(&t[10..11], "T");
        assert_eq!(&t[16..17], ":");
    }
}
