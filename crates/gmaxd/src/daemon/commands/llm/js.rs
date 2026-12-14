//! The few JavaScript conversions the model features lean on: `Number(v)`,
//! truthiness, `String(n)` for numbers, `Number.parseInt(v, 10)` and Node's
//! POSIX `path.basename` and `path.extname`.

use serde_json::Value;

/// ECMAScript's WhiteSpace and LineTerminator code points, what `trim()`
/// and a numeric string's padding strip.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}'
            | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

/// JavaScript truthiness for a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `String(value)`; `undefined` prints as JavaScript does.
pub fn string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(v) => crate::verbs::js_to_string(v),
    }
}

/// `Number(value)` for a JSON value.
pub fn number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => string_to_number(s),
        Some(a @ Value::Array(_)) => string_to_number(&crate::verbs::js_to_string(a)),
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// ToNumber applied to a string: padding trimmed, empty is 0, `0x`, `0o`
/// and `0b` literals, `Infinity` with a sign, else a decimal literal.
pub fn string_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |acc, c| acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0)));
        }
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !decimal_literal(body) {
        return f64::NAN;
    }
    body.parse::<f64>().map(|v| sign * v).unwrap_or(f64::NAN)
}

/// StrUnsignedDecimalLiteral: digits with an optional fraction (either side
/// may be empty, not both) and an optional exponent.
fn decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        digits += i - frac_start;
    }
    if digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let exp_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == exp_start {
            return false;
        }
    }
    i == b.len()
}

/// A number as `JSON.stringify` writes it (`Infinity` and `NaN` are null).
pub fn json_number(v: f64) -> Value {
    crate::search::num(v)
}

/// `String(n)` for a number.
pub fn number_string(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        if v > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        crate::verbs::js_to_string(&json_number(v))
    }
}

/// `Number.parseInt(v, 10)`: leading padding, a sign, then the longest run
/// of decimal digits; NaN when there is none.
pub fn parse_int(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_space);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    let digits: String = body.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return f64::NAN;
    }
    sign * digits.parse::<f64>().unwrap_or(f64::NAN)
}

/// Node's `path.basename(p)`: posix, or win32 on Windows.
pub fn basename(p: &str) -> &str {
    let trimmed = p.trim_end_matches(crate::walk::node_path::is_sep);
    if trimmed.is_empty() {
        return "";
    }
    trimmed.rsplit(crate::walk::node_path::is_sep).next().unwrap_or(trimmed)
}

/// Node's POSIX `path.extname(p)`: from the last `.` of the base name, unless
/// that dot starts the name or there is none.
pub fn extname(p: &str) -> &str {
    let base = basename(p);
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) if base[..i].chars().all(|c| c == '.') => "",
        Some(i) => &base[i..],
    }
}

/// `path.basename(p, ext)`: the suffix comes off when the name is longer.
pub fn basename_without(p: &str, ext: &str) -> String {
    let base = basename(p);
    match base.strip_suffix(ext) {
        Some(stem) if !ext.is_empty() && !stem.is_empty() => stem.to_string(),
        _ => base.to_string(),
    }
}

#[cfg(test)]
mod win32_tests {
    use super::*;

    #[test]
    fn basename_on_windows() {
        crate::paths::as_windows(|| assert_eq!(basename(r"C:\models\x.gguf"), "x.gguf"));
    }
}
