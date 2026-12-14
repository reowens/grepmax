//! JavaScript string semantics over UTF-16 code units. gmax's chunker measures,
//! slices, trims and hashes JS strings, so the port keeps text as `Vec<u16>`.

pub type U16 = Vec<u16>;

pub fn u16s(s: &str) -> U16 {
    s.encode_utf16().collect()
}

pub fn string(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// `String.prototype.trim` whitespace: WhiteSpace plus LineTerminator.
pub fn is_js_space(c: u16) -> bool {
    matches!(
        c,
        0x09 | 0x0A
            | 0x0B
            | 0x0C
            | 0x0D
            | 0x20
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

pub fn trim(s: &[u16]) -> &[u16] {
    let mut a = 0;
    let mut b = s.len();
    while a < b && is_js_space(s[a]) {
        a += 1;
    }
    while b > a && is_js_space(s[b - 1]) {
        b -= 1;
    }
    &s[a..b]
}

pub fn is_blank(s: &[u16]) -> bool {
    trim(s).is_empty()
}

pub fn split_newlines(s: &[u16]) -> Vec<&[u16]> {
    s.split(|&c| c == 0x0A).collect()
}

pub fn join(parts: &[&[u16]], sep: &[u16]) -> U16 {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(sep);
        }
        out.extend_from_slice(p);
    }
    out
}

pub fn count_newlines(s: &[u16]) -> usize {
    s.iter().filter(|&&c| c == 0x0A).count()
}

/// The `\s` class of a non-unicode JS regex, for fancy-regex patterns.
pub const S: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
pub const NS: &str = r"[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
/// The `\w` class of a non-unicode JS regex.
pub const W: &str = "[A-Za-z0-9_]";

pub fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `new RegExp("\\b" + s + "\\b").test(text)` for an all-`\w` `s`.
pub fn has_word(text: &str, s: &str) -> bool {
    let t = text.as_bytes();
    let mut from = 0;
    while let Some(i) = text[from..].find(s) {
        let at = from + i;
        let end = at + s.len();
        let before = at == 0 || !is_word_byte(t[at - 1]);
        let after = end == t.len() || !is_word_byte(t[end]);
        if before && after {
            return true;
        }
        from = at + 1;
        while from < t.len() && !text.is_char_boundary(from) {
            from += 1;
        }
        if from >= t.len() {
            break;
        }
    }
    false
}

pub fn is_all_word(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_word_byte)
}

pub fn starts_upper(s: &str) -> bool {
    s.as_bytes().first().is_some_and(|b| b.is_ascii_uppercase())
}

/// Node's `path.extname`: the last `.` of the basename, unless it leads it.
pub fn extname(p: &str) -> &str {
    let base = p.rsplit(crate::walk::node_path::is_sep).next().unwrap_or(p);
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    }
}

/// `repairLoneSurrogates`: unpaired surrogates become U+FFFD.
pub fn repair_lone_surrogates(s: &mut U16) {
    let n = s.len();
    let mut i = 0;
    while i < n {
        let c = s[i];
        if (0xD800..=0xDBFF).contains(&c) {
            if i + 1 < n && (0xDC00..=0xDFFF).contains(&s[i + 1]) {
                i += 2;
                continue;
            }
            s[i] = 0xFFFD;
        } else if (0xDC00..=0xDFFF).contains(&c) {
            s[i] = 0xFFFD;
        }
        i += 1;
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn extname_on_windows() {
        crate::paths::as_windows(|| {
            assert_eq!(extname(r"C:\a.b\Makefile"), "");
            assert_eq!(extname(r"C:\a\b.ts"), ".ts");
        });
    }
}
