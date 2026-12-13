//! `node:path`'s `win32` functions, as Node runs them on Windows: drive
//! letters and UNC roots kept, `/` and `\` both separators, `\` written.
//! Plain string functions, so they run (and are tested) on any host; the
//! posix callers switch to them with `cfg!(windows)`.

fn is_sep(c: u8) -> bool {
    c == b'/' || c == b'\\'
}

/// `normalizeString(path, allowAboveRoot, "\\", isPathSeparator)`.
fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let b = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length = 0usize;
    let mut last_slash: isize = -1;
    let mut dots: i32 = 0;
    let mut code = 0u8;
    let mut i = 0usize;
    while i <= b.len() {
        if i < b.len() {
            code = b[i];
        } else if is_sep(code) {
            break;
        } else {
            code = b'/';
        }
        if is_sep(code) {
            if last_slash == i as isize - 1 || dots == 1 {
            } else if dots == 2 {
                if res.len() < 2 || last_segment_length != 2 || !res.ends_with("..") {
                    if res.len() > 2 {
                        match res.rfind('\\') {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(idx) => {
                                res.truncate(idx);
                                last_segment_length = res.rfind('\\').map_or(res.len(), |j| res.len() - 1 - j);
                            }
                        }
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    res.push_str(if res.is_empty() { ".." } else { "\\.." });
                    last_segment_length = 2;
                }
            } else {
                let seg = &path[(last_slash + 1) as usize..i];
                if !res.is_empty() {
                    res.push('\\');
                }
                res.push_str(seg);
                last_segment_length = i - (last_slash + 1) as usize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    res
}

/// The root of a path as `win32.resolve` reads it: the device (`C:` or
/// `\\server\share`), where the rest starts, and whether it is absolute.
fn root(path: &str) -> (String, usize, bool) {
    let b = path.as_bytes();
    let len = b.len();
    if len == 0 {
        return (String::new(), 0, false);
    }
    if len == 1 {
        return if is_sep(b[0]) { (String::new(), 1, true) } else { (String::new(), 0, false) };
    }
    if is_sep(b[0]) {
        if is_sep(b[1]) {
            let mut j = 2;
            let mut last = j;
            while j < len && !is_sep(b[j]) {
                j += 1;
            }
            if j < len && j != last {
                let first = &path[last..j];
                last = j;
                while j < len && is_sep(b[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_sep(b[j]) {
                        j += 1;
                    }
                    if j == len || j != last {
                        return (format!("\\\\{first}\\{}", &path[last..j]), j, true);
                    }
                }
            }
        }
        return (String::new(), 1, true);
    }
    if b[0].is_ascii_alphabetic() && b[1] == b':' {
        let abs = len > 2 && is_sep(b[2]);
        return (path[..2].to_string(), if abs { 3 } else { 2 }, abs);
    }
    (String::new(), 0, false)
}

/// `path.win32.isAbsolute(p)`.
pub fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    match b.len() {
        0 => false,
        _ if is_sep(b[0]) => true,
        n => n > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && is_sep(b[2]),
    }
}

/// `path.win32.resolve(...args)` with `cwd` as `process.cwd()`.
pub fn resolve(args: &[&str], cwd: &str) -> String {
    let mut resolved_device = String::new();
    let mut resolved_tail = String::new();
    let mut resolved_absolute = false;
    let mut i = args.len() as isize - 1;
    while i >= -1 {
        let path: String = if i >= 0 {
            let p = args[i as usize];
            if p.is_empty() {
                i -= 1;
                continue;
            }
            p.to_string()
        } else if resolved_device.is_empty() || cwd.get(..2).is_some_and(|d| d.eq_ignore_ascii_case(&resolved_device)) {
            cwd.to_string()
        } else {
            format!("{resolved_device}\\")
        };
        let (device, root_end, is_abs) = root(&path);
        if !device.is_empty() {
            if !resolved_device.is_empty() {
                if !device.eq_ignore_ascii_case(&resolved_device) {
                    i -= 1;
                    continue;
                }
            } else {
                resolved_device = device;
            }
        }
        if resolved_absolute {
            if !resolved_device.is_empty() {
                break;
            }
        } else {
            resolved_tail = format!("{}\\{resolved_tail}", &path[root_end..]);
            resolved_absolute = is_abs;
            if is_abs && !resolved_device.is_empty() {
                break;
            }
        }
        i -= 1;
    }
    let tail = normalize_string(&resolved_tail, !resolved_absolute);
    if resolved_absolute {
        format!("{resolved_device}\\{tail}")
    } else {
        let out = format!("{resolved_device}{tail}");
        if out.is_empty() { ".".into() } else { out }
    }
}

/// `path.win32.normalize(p)`.
pub fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let (device, root_end, is_abs) = root(p);
    let mut tail = if root_end < p.len() { normalize_string(&p[root_end..], !is_abs) } else { String::new() };
    if tail.is_empty() && !is_abs {
        tail = ".".into();
    }
    if !tail.is_empty() && is_sep(p.as_bytes()[p.len() - 1]) {
        tail.push('\\');
    }
    match (device.is_empty(), is_abs) {
        (true, true) => format!("\\{tail}"),
        (true, false) => tail,
        (false, true) => format!("{device}\\{tail}"),
        (false, false) => format!("{device}{tail}"),
    }
}

/// `path.win32.join(a, b)`.
pub fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => ".".into(),
        (true, false) => normalize(b),
        (false, true) => normalize(a),
        (false, false) => normalize(&format!("{a}\\{b}")),
    }
}

/// `path.win32.relative(from, to)`; case is ignored as Node does (ASCII).
pub fn relative(from: &str, to: &str, cwd: &str) -> String {
    if from == to {
        return String::new();
    }
    let from_orig = resolve(&[from], cwd);
    let to_orig = resolve(&[to], cwd);
    if from_orig == to_orig {
        return String::new();
    }
    let from = from_orig.to_ascii_lowercase();
    let to = to_orig.to_ascii_lowercase();
    if from == to {
        return String::new();
    }
    let (fb, tb) = (from.as_bytes(), to.as_bytes());
    let mut from_start = 0;
    while from_start < fb.len() && fb[from_start] == b'\\' {
        from_start += 1;
    }
    let mut from_end = fb.len();
    while from_end > from_start + 1 && fb[from_end - 1] == b'\\' {
        from_end -= 1;
    }
    let from_len = from_end - from_start;
    let mut to_start = 0;
    while to_start < tb.len() && tb[to_start] == b'\\' {
        to_start += 1;
    }
    let mut to_end = tb.len();
    while to_end > to_start + 1 && tb[to_end - 1] == b'\\' {
        to_end -= 1;
    }
    let to_len = to_end - to_start;
    let length = from_len.min(to_len);
    let mut last_common_sep: isize = -1;
    let mut i = 0;
    while i < length {
        let c = fb[from_start + i];
        if c != tb[to_start + i] {
            break;
        } else if c == b'\\' {
            last_common_sep = i as isize;
        }
        i += 1;
    }
    if i != length {
        if last_common_sep == -1 {
            return to_orig;
        }
    } else {
        if to_len > length {
            if tb[to_start + i] == b'\\' {
                return to_orig[to_start + i + 1..].to_string();
            }
            if i == 2 {
                return to_orig[to_start + i..].to_string();
            }
        }
        if from_len > length {
            if fb[from_start + i] == b'\\' {
                last_common_sep = i as isize;
            } else if i == 2 {
                last_common_sep = 3;
            }
        }
        if last_common_sep == -1 {
            last_common_sep = 0;
        }
    }
    let mut out = String::new();
    let mut k = from_start + (last_common_sep + 1) as usize;
    while k <= from_end {
        if k == from_end || fb[k] == b'\\' {
            out.push_str(if out.is_empty() { ".." } else { "\\.." });
        }
        k += 1;
    }
    let to_start = to_start + last_common_sep as usize;
    if !out.is_empty() {
        return format!("{out}{}", &to_orig[to_start..to_end]);
    }
    let to_start = if to_orig.as_bytes().get(to_start) == Some(&b'\\') { to_start + 1 } else { to_start };
    to_orig[to_start..to_end].to_string()
}

/// `isWithinResolved` with `path.sep` `\`.
pub fn is_within(root: &str, candidate: &str, cwd: &str) -> bool {
    let rel = relative(root, candidate, cwd);
    rel.is_empty() || (rel != ".." && !rel.starts_with("..\\") && !is_absolute(&rel))
}

/// `path.win32.dirname(p)`.
pub fn dirname(p: &str) -> String {
    let b = p.as_bytes();
    let len = b.len();
    if len == 0 {
        return ".".into();
    }
    if len == 1 {
        return if is_sep(b[0]) { p.into() } else { ".".into() };
    }
    let (device, root_end, is_abs) = root(p);
    let root_end: isize = if device.is_empty() && !is_abs { -1 } else { root_end as isize };
    let offset = root_end.max(0) as usize;
    if !device.is_empty() && device.starts_with("\\\\") && root_end as usize == len {
        return p.into();
    }
    let mut end: isize = -1;
    let mut matched_slash = true;
    let mut i = len as isize - 1;
    while i >= offset as isize {
        if is_sep(b[i as usize]) {
            if !matched_slash {
                end = i;
                break;
            }
        } else {
            matched_slash = false;
        }
        i -= 1;
    }
    if end == -1 {
        if root_end == -1 {
            return ".".into();
        }
        end = root_end;
    }
    p[..end as usize].to_string()
}

/// `path.win32.basename(p)`.
pub fn basename(p: &str) -> &str {
    let b = p.as_bytes();
    let mut start = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' { 2 } else { 0 };
    let mut end: Option<usize> = None;
    let mut matched_slash = true;
    let mut i = b.len();
    while i > start {
        i -= 1;
        if is_sep(b[i]) {
            if !matched_slash {
                start = i + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
    }
    match end {
        Some(e) => &p[start..e],
        None => "",
    }
}

/// A canonical path as Node's `fs.realpathSync` prints it: std's verbatim
/// `\\?\C:\` and `\\?\UNC\server\share` prefixes dropped.
pub fn strip_verbatim(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CWD: &str = r"C:\Users\me\proj";

    #[test]
    fn resolve_keeps_the_drive() {
        assert_eq!(resolve(&[r"C:\Users\me\proj", ""], CWD), r"C:\Users\me\proj");
        assert_eq!(resolve(&[r"C:\Users\me\proj\", "utils/a.ts"], CWD), r"C:\Users\me\proj\utils\a.ts");
        assert_eq!(resolve(&[r"C:\Users\me\proj", r"..\x"], CWD), r"C:\Users\me\x");
        assert_eq!(resolve(&["/", "utils"], CWD), r"C:\utils");
        assert_eq!(resolve(&[r"c:/a/./b/../c"], CWD), r"c:\a\c");
        assert_eq!(resolve(&["src"], CWD), r"C:\Users\me\proj\src");
        assert_eq!(resolve(&[r"D:\a", r"C:\b"], CWD), r"C:\b");
        assert_eq!(resolve(&[r"\\server\share\x\..\y"], CWD), r"\\server\share\y");
    }

    #[test]
    fn relative_and_containment() {
        assert_eq!(relative(r"C:\p", r"C:\p\utils\a.ts", CWD), r"utils\a.ts");
        assert_eq!(relative(r"C:\p", r"c:\P\utils", CWD), "utils");
        assert_eq!(relative(r"C:\p\a", r"C:\p\b", CWD), r"..\b");
        assert_eq!(relative(r"C:\", r"C:\foo", CWD), "foo");
        assert_eq!(relative(r"C:\p", r"D:\p", CWD), r"D:\p");
        assert!(is_within(r"C:\p", r"C:\p\utils\rust-daemon.ts", CWD));
        assert!(!is_within(r"C:\p", r"C:\pp\x", CWD));
        assert!(!is_within(r"C:\p", r"D:\p\x", CWD));
    }

    #[test]
    fn normalize_join_dirname_basename() {
        assert_eq!(normalize(r"C:\a\\b\.\c\"), r"C:\a\b\c\");
        assert_eq!(join(r"C:\a", "b/c.ts"), r"C:\a\b\c.ts");
        assert_eq!(join(r"C:\a", ".gmax"), r"C:\a\.gmax");
        assert_eq!(dirname(r"C:\a\b"), r"C:\a");
        assert_eq!(dirname(r"C:\a"), r"C:\");
        assert_eq!(dirname(r"C:\"), r"C:\");
        assert_eq!(dirname("a"), ".");
        assert_eq!(basename(r"C:\a\b.ts"), "b.ts");
        assert_eq!(basename(r"C:\a\b\"), "b");
        assert!(is_absolute(r"C:\a") && is_absolute("/a") && !is_absolute("C:a") && !is_absolute("a"));
        assert_eq!(strip_verbatim(r"\\?\C:\a"), r"C:\a");
        assert_eq!(strip_verbatim(r"\\?\UNC\s\h\a"), r"\\s\h\a");
    }
}
