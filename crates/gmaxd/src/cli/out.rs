//! Writing and formatting as Node's CLI does: `process.stdout.write`, help
//! width from the terminal, `JSON.stringify`, `Number#toString`,
//! `localeCompare` for the ASCII names gmax sorts.

use serde_json::Value;
use std::cmp::Ordering;
use std::io::Write;

pub fn stdout(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes());
    let _ = o.flush();
}

pub fn stderr(s: &str) {
    let mut e = std::io::stderr().lock();
    let _ = e.write_all(s.as_bytes());
    let _ = e.flush();
}

/// A LanceDB error as the Node binding's `convert_error` words it: the
/// error, then each cause appended as `Caused by: ...` with no line break
/// before it, indented 2 more spaces a level.
pub fn binding_error(e: &(dyn std::error::Error + 'static)) -> String {
    let mut message = e.to_string();
    let mut cause = e.source();
    let mut indent = 2;
    while let Some(err) = cause {
        let pad = " ".repeat(indent);
        let text = format!("Caused by: {err}");
        message.push_str(&text.lines().map(|l| format!("{pad}{l}")).collect::<Vec<_>>().join("\n"));
        cause = err.source();
        indent += 2;
    }
    message
}

/// `console.log`.
pub fn log(s: &str) {
    stdout(&format!("{s}\n"));
}

/// `console.error`.
pub fn error(s: &str) {
    stderr(&format!("{s}\n"));
}

/// `console.warn`.
pub fn warn(s: &str) {
    stderr(&format!("{s}\n"));
}

/// The terminal's columns when `fd` is a TTY.
pub fn columns(fd: i32) -> Option<usize> {
    if !is_tty(fd) {
        return None;
    }
    crate::sys::term::window_size(fd).and_then(|(cols, _)| (cols > 0).then_some(cols))
}

pub fn is_tty(fd: i32) -> bool {
    crate::sys::term::is_tty(fd)
}

/// commander's help width: the stream's columns on a TTY, else 80.
pub fn help_width(error: bool) -> usize {
    columns(if error { 2 } else { 1 }).unwrap_or(80)
}

/// `JSON.stringify` for the values gmax prints, a client's infinities and
/// lone surrogates (`js_json`) included.
pub fn json_stringify(v: &Value) -> String {
    super::js_json::finish(stringify(v))
}

fn stringify(v: &Value) -> String {
    match v {
        Value::Number(n) => n.as_f64().map(js_number).unwrap_or_else(|| n.to_string()),
        Value::Array(a) => format!("[{}]", a.iter().map(stringify).collect::<Vec<_>>().join(",")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter().map(|(k, v)| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), stringify(v))).collect::<Vec<_>>().join(",")
        ),
        _ => v.to_string(),
    }
}

/// libuv's `uv_translate_sys_error` for the Windows errors a file call
/// meets, as the C library's errno values the Unix table below matches.
fn uv_errno_for_windows(code: i32) -> Option<i32> {
    Some(match code {
        2 | 3 | 15 | 53 | 123 | 161 | 267 => libc::ENOENT,
        5 => libc::EPERM,
        80 | 183 => libc::EEXIST,
        112 => libc::ENOSPC,
        206 => libc::ENAMETOOLONG,
        19 => libc::EROFS,
        _ => return None,
    })
}

/// Node's message for a failed `fs` call: `CODE: description, syscall 'path'`
/// (libuv's `uv_strerror` text), with ` -> 'dest'` for a rename.
pub fn node_fs_error(e: &std::io::Error, syscall: &str, path: &str, dest: Option<&str>) -> String {
    let raw = if cfg!(windows) { e.raw_os_error().and_then(uv_errno_for_windows) } else { e.raw_os_error() };
    let (code, text) = match raw {
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EPERM) => ("EPERM", "operation not permitted"),
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        Some(libc::EISDIR) => ("EISDIR", "illegal operation on a directory"),
        Some(libc::EEXIST) => ("EEXIST", "file already exists"),
        Some(libc::EROFS) => ("EROFS", "read-only file system"),
        Some(libc::ENOSPC) => ("ENOSPC", "no space left on device"),
        Some(libc::ELOOP) => ("ELOOP", "too many symbolic links encountered"),
        Some(libc::ENAMETOOLONG) => ("ENAMETOOLONG", "name too long"),
        _ => return e.to_string(),
    };
    match dest {
        Some(d) => format!("{code}: {text}, {syscall} '{path}' -> '{d}'"),
        None => format!("{code}: {text}, {syscall} '{path}'"),
    }
}

/// `Number.prototype.toString()`: shortest round trip, exponent outside
/// 1e-6 <= |v| < 1e21.
pub fn js_number(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == 0.0 {
        return "0".into();
    }
    let abs = v.abs();
    if (1e-6..1e21).contains(&abs) {
        let s = format!("{v}");
        return s;
    }
    let s = format!("{v:e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    format!("{m}e{}{e}", if e >= 0 { "+" } else { "" })
}

/// `n.toFixed(digits)`: the exact decimal value rounded half up, as the
/// spec picks the larger of 2 equally near results.
pub fn to_fixed(v: f64, digits: usize) -> String {
    if !v.is_finite() || v.abs() >= 1e21 {
        return js_number(v);
    }
    if v < 0.0 {
        return format!("-{}", to_fixed(-v, digits));
    }
    let exact = format!("{:.1100}", v);
    let (int, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut kept: Vec<u8> = int.bytes().chain(frac.bytes().take(digits)).collect();
    if frac.as_bytes().get(digits).is_some_and(|&b| b >= b'5') {
        let mut i = kept.len();
        loop {
            if i == 0 {
                kept.insert(0, b'1');
                break;
            }
            i -= 1;
            if kept[i] == b'9' {
                kept[i] = b'0';
            } else {
                kept[i] += 1;
                break;
            }
        }
    }
    let split = kept.len() - digits;
    let (a, b) = kept.split_at(split);
    let a = String::from_utf8_lossy(a);
    if digits == 0 { a.into_owned() } else { format!("{a}.{}", String::from_utf8_lossy(b)) }
}

/// `Math.round(x)`: half toward +Infinity.
pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `n.toLocaleString()` in en-US for integers: thousands separators.
pub fn locale_int(v: i64) -> String {
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0 { format!("-{out}") } else { out }
}

/// `a.localeCompare(b)`: ICU's root collation, as the daemon's verbs sort.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    crate::verbs::locale_compare(a, b)
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_path_not_found_reads_as_enoent() {
        assert_eq!(super::uv_errno_for_windows(3), Some(libc::ENOENT));
        assert_eq!(super::uv_errno_for_windows(5), Some(libc::EPERM));
        assert_eq!(super::uv_errno_for_windows(9999), None);
    }

    use super::*;

    #[test]
    fn numbers_print_as_javascript_does() {
        assert_eq!(js_number(16.0), "16");
        assert_eq!(js_number(0.1), "0.1");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_number(1.5e-8), "1.5e-8");
        assert_eq!(js_number(1e-6), "0.000001");
        assert_eq!(js_number(9.99e-7), "9.99e-7");
        assert_eq!(js_number(-2e-7), "-2e-7");
        assert_eq!(js_number(1e20), "100000000000000000000");
        assert_eq!(to_fixed(1.005, 1), "1.0");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(0.05, 1), "0.1");
        assert_eq!(to_fixed(9.96, 1), "10.0");
        assert_eq!(to_fixed(-0.04, 1), "-0.0");
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(locale_int(1234567), "1,234,567");
        assert_eq!(locale_compare("list", "last"), Ordering::Greater);
        assert_eq!(locale_compare("a", "B"), Ordering::Less);
        assert_eq!(locale_compare("a_b", "a.b"), Ordering::Less);
    }
}
