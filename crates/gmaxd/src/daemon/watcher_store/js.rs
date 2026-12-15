//! A watcher entry's value as msgpackr's `unpack` hands it to Node's
//! `listWatchers` and `watch status`: msgpackr's built-in extensions
//! (`currentExtensions` in msgpackr 1.12.1's `unpack.js`) read into the
//! JavaScript values they make, and what those statements do with each: a
//! template string (`String(v)`), arithmetic (`Number(v)`), truthiness,
//! `??` and `new Date(v).toISOString()`, with what each throws.

use crate::cli::out::js_number;
use crate::daemon::commands::llm::js::string_to_number;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Js {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    /// A BigInt (extension 0x42), in decimal.
    BigInt(String),
    Str(String),
    /// A Buffer (bin 8, 16 or 32), which prints as its bytes read as UTF-8.
    Buffer(Vec<u8>),
    Array(Vec<Js>),
    Object(Vec<(String, Js)>),
    /// A Date (extension 0xff) at its time value; `NaN` is an invalid one.
    Date(f64),
    /// A Set (extension 0x73).
    Set(Vec<Js>),
    /// An Error (extension 0x65), as `Error.prototype.toString` prints it.
    Error(String),
    /// A RegExp (extension 0x78), as `RegExp.prototype.toString` prints it.
    RegExp(String),
    /// A typed array (extension 0x74): its elements as `String` prints them.
    Typed(Vec<String>),
    /// An object whose printed form is its tag, such as `[object ArrayBuffer]`.
    Tagged(&'static str),
}

/// What a statement throws: its constructor's name and message.
#[derive(Debug, Clone, PartialEq)]
pub struct Thrown {
    pub name: &'static str,
    pub message: String,
}

impl Thrown {
    pub fn new(name: &'static str, message: impl Into<String>) -> Self {
        Thrown { name, message: message.into() }
    }

    /// The line Node's uncaught error starts with.
    pub fn line(&self) -> String {
        format!("{}: {}", self.name, self.message)
    }
}

const MIX: &str = "Cannot mix BigInt and other types, use explicit conversions";

static UNDEFINED: Js = Js::Undefined;

impl Js {
    /// `v[key]`: an object's own field, else `undefined`.
    pub fn get(&self, key: &str) -> &Js {
        match self {
            Js::Object(fields) => fields.iter().find(|(k, _)| k == key).map_or(&UNDEFINED, |(_, v)| v),
            _ => &UNDEFINED,
        }
    }

    /// `v?.[key]`.
    pub fn opt(&self, key: &str) -> &Js {
        if self.nullish() { &UNDEFINED } else { self.get(key) }
    }

    /// `v[i]` on an array or a string; `undefined` on anything else.
    pub fn index(&self, i: usize) -> Js {
        match self {
            Js::Array(items) => items.get(i).cloned().unwrap_or(Js::Undefined),
            Js::Str(s) => s.encode_utf16().nth(i).map_or(Js::Undefined, |u| Js::Str(String::from_utf16_lossy(&[u]))),
            _ => Js::Undefined,
        }
    }

    pub fn nullish(&self) -> bool {
        matches!(self, Js::Undefined | Js::Null)
    }

    pub fn truthy(&self) -> bool {
        match self {
            Js::Undefined | Js::Null => false,
            Js::Bool(b) => *b,
            Js::Number(n) => *n != 0.0 && !n.is_nan(),
            Js::BigInt(d) => d != "0",
            Js::Str(s) => !s.is_empty(),
            _ => true,
        }
    }

    /// `String(v)`, as a template string prints it.
    pub fn to_str(&self) -> String {
        match self {
            Js::Undefined => "undefined".into(),
            Js::Null => "null".into(),
            Js::Bool(b) => b.to_string(),
            Js::Number(n) => js_number(*n),
            Js::BigInt(d) => d.clone(),
            Js::Str(s) => s.clone(),
            Js::Buffer(b) => String::from_utf8_lossy(b).into_owned(),
            // `Array.prototype.join`: a missing element prints as nothing.
            Js::Array(items) => items.iter().map(|v| if v.nullish() { String::new() } else { v.to_str() }).collect::<Vec<_>>().join(","),
            Js::Object(_) => "[object Object]".into(),
            Js::Date(t) => date_string(*t),
            Js::Set(_) => "[object Set]".into(),
            Js::Error(s) | Js::RegExp(s) => s.clone(),
            Js::Typed(items) => items.join(","),
            Js::Tagged(tag) => (*tag).into(),
        }
    }

    /// `Number(v)` as arithmetic takes it (`Date.now() - v`, `v / 1000`):
    /// a Date's time value, an object's printed form read as a number, and
    /// a BigInt throws.
    pub fn to_number(&self) -> Result<f64, Thrown> {
        Ok(match self {
            Js::Undefined => f64::NAN,
            Js::Null => 0.0,
            Js::Bool(b) => f64::from(u8::from(*b)),
            Js::Number(n) => *n,
            Js::BigInt(_) => return Err(Thrown::new("TypeError", MIX)),
            Js::Date(t) => *t,
            other => string_to_number(&other.to_str()),
        })
    }

    /// The number `process.kill(pid, 0)` signals, or `None` where its
    /// `pid != (pid | 0)` check throws (which `isProcessRunning` catches):
    /// the loose comparison reads an object, a Date included, through its
    /// printed form.
    pub fn kill_pid(&self) -> Option<f64> {
        let n = match self {
            Js::Undefined | Js::Null | Js::BigInt(_) => return None,
            Js::Bool(b) => f64::from(u8::from(*b)),
            Js::Number(n) => *n,
            other => string_to_number(&other.to_str()),
        };
        (n == to_int32(n)).then_some(n)
    }

    /// `new Date(v)`'s time value: a Date's own, a string parsed, anything
    /// else as a number; a BigInt throws.
    pub fn date_value(&self) -> Result<f64, Thrown> {
        let t = match self {
            Js::Date(t) => *t,
            Js::BigInt(_) => return Err(Thrown::new("TypeError", "Cannot convert a BigInt value to a number")),
            Js::Undefined => f64::NAN,
            Js::Null => 0.0,
            Js::Bool(b) => f64::from(u8::from(*b)),
            Js::Number(n) => *n,
            // `Date.parse`, for the ISO form a Date prints as JSON.
            other => chrono::DateTime::parse_from_rfc3339(&other.to_str()).map_or(f64::NAN, |d| d.timestamp_millis() as f64),
        };
        Ok(time_clip(t))
    }

    /// `new Date(v).toISOString()`, which throws on an invalid date.
    pub fn iso(&self) -> Result<String, Thrown> {
        let t = self.date_value()?;
        iso_string(t).ok_or_else(|| Thrown::new("RangeError", "Invalid time value"))
    }

    /// `JSON.stringify`'s view of the value, a BigInt as `<digits>n` (the
    /// replacer msgpackr passes); `undefined` fields are left out.
    pub fn to_json(&self) -> Value {
        match self {
            Js::Undefined | Js::Null => Value::Null,
            Js::Bool(b) => Value::Bool(*b),
            Js::Number(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 => Value::from(*n as i64),
            Js::Number(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
            Js::BigInt(d) => Value::String(format!("{d}n")),
            Js::Str(s) => Value::String(s.clone()),
            Js::Buffer(b) => Value::String(String::from_utf8_lossy(b).into_owned()),
            Js::Array(items) => Value::Array(items.iter().map(Js::to_json).collect()),
            Js::Object(fields) => {
                Value::Object(fields.iter().filter(|(_, v)| *v != Js::Undefined).map(|(k, v)| (k.clone(), v.to_json())).collect())
            }
            Js::Date(t) => iso_string(*t).map_or(Value::Null, Value::String),
            Js::Typed(items) => Value::Object(items.iter().enumerate().map(|(i, v)| (i.to_string(), Value::String(v.clone()))).collect()),
            Js::Set(_) | Js::Error(_) | Js::RegExp(_) | Js::Tagged(_) => Value::Object(serde_json::Map::new()),
        }
    }

    /// A flat record's scalar, as `codec::decode_value` reads it.
    pub fn from_scalar(v: &crate::meta::codec::JsValue) -> Js {
        use crate::meta::codec::JsValue;
        match v {
            JsValue::Undefined => Js::Undefined,
            JsValue::Null => Js::Null,
            JsValue::Bool(b) => Js::Bool(*b),
            JsValue::Number(n) => Js::Number(*n),
            JsValue::Str(s) => Js::Str(s.clone()),
        }
    }
}

/// ToInt32: `n | 0`.
fn to_int32(n: f64) -> f64 {
    if !n.is_finite() {
        return 0.0;
    }
    let m = n.trunc().rem_euclid(4_294_967_296.0);
    if m >= 2_147_483_648.0 { m - 4_294_967_296.0 } else { m }
}

/// TimeClip: past 8.64e15 ms either way the date is invalid.
pub fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 { f64::NAN } else { t.trunc() + 0.0 }
}

const MS_PER_DAY: f64 = 86_400_000.0;

/// Year, month (1 to 12) and day of a count of days since 1970-01-01.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The calendar fields of a time value: year, month, day, hours, minutes,
/// seconds, milliseconds and weekday (0 is Sunday).
fn fields(t: f64) -> (i64, i64, i64, i64, i64, i64, i64, i64) {
    let days = (t / MS_PER_DAY).floor() as i64;
    let ms = (t - days as f64 * MS_PER_DAY) as i64;
    let (y, m, d) = civil(days);
    (y, m, d, ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000, (days + 4).rem_euclid(7))
}

/// `Date.prototype.toISOString`; `None` for an invalid date.
pub fn iso_string(t: f64) -> Option<String> {
    if t.is_nan() {
        return None;
    }
    let (y, m, d, h, min, s, ms, _) = fields(t);
    let year = if (0..=9999).contains(&y) { format!("{y:04}") } else { format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.abs()) };
    Some(format!("{year}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}.{ms:03}Z"))
}

/// The local time zone at `t`: its offset in seconds east of UTC and its
/// abbreviation (`localtime_r`, which reads `TZ`).
fn local_zone(t: f64) -> (i64, String) {
    let secs = (t / 1000.0).floor() as libc::time_t;
    // SAFETY: `localtime_r` writes only into `tm`, and `tm_zone` points
    // into the C library's static zone names.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return (0, "UTC".into());
        }
        let zone = if tm.tm_zone.is_null() { String::new() } else { std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned() };
        (tm.tm_gmtoff as i64, zone)
    }
}

/// `Date.prototype.toString`, in the local time zone. V8 names the zone
/// from ICU; UTC and GMT take their ICU names, any other zone its
/// abbreviation.
pub fn date_string(t: f64) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let (offset, zone) = local_zone(t);
    let (y, m, d, h, min, s, _, wd) = fields(t + offset as f64 * 1000.0);
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let year = if y < 0 { format!("-{:04}", -y) } else { format!("{y:04}") };
    let sign = if offset < 0 { '-' } else { '+' };
    let name = match zone.as_str() {
        "UTC" => "Coordinated Universal Time".to_string(),
        "GMT" => "Greenwich Mean Time".to_string(),
        _ => zone,
    };
    format!(
        "{} {} {d:02} {year} {h:02}:{min:02}:{s:02} GMT{sign}{:02}{:02} ({name})",
        DAYS[wd as usize],
        MONTHS[(m - 1) as usize],
        offset.abs() / 3600,
        offset.abs() / 60 % 60,
    )
}

/// Extension 0xff: a 4, 8 or 12 byte timestamp, else an invalid date.
pub fn timestamp(data: &[u8]) -> Js {
    let b = |i: usize| f64::from(data[i]);
    let t = match data.len() {
        4 => (b(0) * 16_777_216.0 + b(1) * 65536.0 + b(2) * 256.0 + b(3)) * 1000.0,
        8 => {
            let nanos = (u32::from(data[0]) << 22) + (u32::from(data[1]) << 14) + (u32::from(data[2]) << 6) + (u32::from(data[3]) >> 2);
            let secs = f64::from(data[3] & 3) * 4_294_967_296.0 + b(4) * 16_777_216.0 + b(5) * 65536.0 + b(6) * 256.0 + b(7);
            f64::from(nanos) / 1_000_000.0 + secs * 1000.0
        }
        12 => {
            // `(data[0] << 24)` is a signed 32-bit shift in JavaScript.
            let nanos = ((u32::from(data[0]) << 24) + (u32::from(data[1]) << 16) + (u32::from(data[2]) << 8) + u32::from(data[3])) as i32;
            let high = if data[4] & 0x80 != 0 { -281_474_976_710_656.0 } else { 0.0 };
            let secs = high + b(6) * 1_099_511_627_776.0 + b(7) * 4_294_967_296.0 + b(8) * 16_777_216.0 + b(9) * 65536.0 + b(10) * 256.0 + b(11);
            f64::from(nanos) / 1_000_000.0 + secs * 1000.0
        }
        _ => f64::NAN,
    };
    Js::Date(time_clip(t))
}

/// Extension 0x42: a big-endian two's complement integer.
pub fn bigint(data: &[u8]) -> Result<Js, Thrown> {
    if data.is_empty() {
        return Err(Thrown::new("TypeError", "Cannot convert undefined to a BigInt"));
    }
    let negative = data[0] & 0x80 != 0;
    let mut mag: Vec<u8> = data.to_vec();
    if negative {
        // Two's complement: invert and add 1.
        for b in mag.iter_mut() {
            *b = !*b;
        }
        for b in mag.iter_mut().rev() {
            let (v, carry) = b.overflowing_add(1);
            *b = v;
            if !carry {
                break;
            }
        }
    }
    let mut digits = Vec::new();
    while mag.iter().any(|&b| b != 0) {
        let mut rem = 0u32;
        for b in mag.iter_mut() {
            let cur = (rem << 8) | u32::from(*b);
            *b = (cur / 1_000_000_000) as u8;
            rem = cur % 1_000_000_000;
        }
        digits.push(rem);
    }
    let mut out = digits.pop().map_or_else(|| "0".to_string(), |d| d.to_string());
    for d in digits.iter().rev() {
        out.push_str(&format!("{d:09}"));
    }
    Ok(Js::BigInt(if negative && out != "0" { format!("-{out}") } else { out }))
}

/// Extension 0x74: a typed array over the bytes after the type code, an
/// ArrayBuffer (16) or a DataView (17).
pub fn typed(data: &[u8]) -> Result<Js, Thrown> {
    const NAMES: [&str; 11] =
        ["Int8", "Uint8", "Uint8Clamped", "Int16", "Uint16", "Int32", "Uint32", "Float32", "Float64", "BigInt64", "BigUint64"];
    let Some(&code) = data.first() else {
        return Err(Thrown::new("Error", "Could not find typed array for code undefined"));
    };
    let bytes = &data[1..];
    let Some(name) = NAMES.get(code as usize) else {
        return match code {
            16 => Ok(Js::Tagged("[object ArrayBuffer]")),
            17 => Ok(Js::Tagged("[object DataView]")),
            _ => Err(Thrown::new("Error", format!("Could not find typed array for code {code}"))),
        };
    };
    let size = [1, 1, 1, 2, 2, 4, 4, 4, 8, 8, 8][code as usize];
    if bytes.len() % size != 0 {
        return Err(Thrown::new("RangeError", format!("byte length of {name}Array should be a multiple of {size}")));
    }
    let items = bytes
        .chunks(size)
        .map(|c| {
            let a = |n: usize| -> [u8; 8] {
                let mut x = [0u8; 8];
                x[..n].copy_from_slice(&c[..n]);
                x
            };
            match code {
                0 => (c[0] as i8).to_string(),
                1 | 2 => c[0].to_string(),
                3 => i16::from_le_bytes([c[0], c[1]]).to_string(),
                4 => u16::from_le_bytes([c[0], c[1]]).to_string(),
                5 => i32::from_le_bytes([c[0], c[1], c[2], c[3]]).to_string(),
                6 => u32::from_le_bytes([c[0], c[1], c[2], c[3]]).to_string(),
                7 => js_number(f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]]))),
                8 => js_number(f64::from_le_bytes(a(8))),
                9 => i64::from_le_bytes(a(8)).to_string(),
                _ => u64::from_le_bytes(a(8)).to_string(),
            }
        })
        .collect();
    Ok(Js::Typed(items))
}

const ERRORS: [&str; 8] = ["Error", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError", "URIError", "AggregateError"];

/// Extension 0x65 over the value after it, `[name, message, cause]`: the
/// named constructor called with the message, else an `Error` given the
/// name; what `Error.prototype.toString` prints.
pub fn error(data: &Js) -> Result<Js, Thrown> {
    let name = data.index(0);
    let message = data.index(1);
    let known = matches!(&name, Js::Str(n) if ERRORS.contains(&n.as_str()));
    let (name, message) = match &name {
        // `AggregateError(errors, options)`: the message is its options.
        Js::Str(n) if n == "AggregateError" => match &message {
            Js::Str(_) | Js::Array(_) | Js::Set(_) | Js::Typed(_) => (n.clone(), "[object Object]".to_string()),
            other => {
                let shown = match other {
                    Js::Undefined | Js::Null => other.to_str(),
                    Js::Number(_) => format!("number {}", other.to_str()),
                    Js::Bool(_) => format!("boolean {}", other.to_str()),
                    Js::BigInt(_) => format!("bigint {}", other.to_str()),
                    _ => "object is not iterable (cannot read property Symbol(Symbol.iterator))".to_string(),
                };
                let message = if shown.ends_with(')') { shown } else { format!("{shown} is not iterable (cannot read property Symbol(Symbol.iterator))") };
                return Err(Thrown::new("TypeError", message));
            }
        },
        Js::Str(n) if known => (n.clone(), message_of(&message)),
        // `error.name = data[0]`: an undefined name prints as `Error`.
        Js::Undefined => ("Error".to_string(), message_of(&message)),
        other => (other.to_str(), message_of(&message)),
    };
    Ok(Js::Error(match (name.is_empty(), message.is_empty()) {
        (true, _) => message,
        (_, true) => name,
        _ => format!("{name}: {message}"),
    }))
}

fn message_of(v: &Js) -> String {
    if *v == Js::Undefined { String::new() } else { v.to_str() }
}

/// Extension 0x78 over the value after it, `[source, flags]`: `new
/// RegExp(source, flags)` as `RegExp.prototype.toString` prints it. Flags
/// are checked as the constructor checks them; the pattern is printed as
/// given (V8's own pattern errors are not reproduced).
pub fn regexp(data: &Js) -> Result<Js, Thrown> {
    let source = match data.index(0) {
        Js::Undefined => String::new(),
        v => v.to_str(),
    };
    let flags = match data.index(1) {
        Js::Undefined => String::new(),
        v => v.to_str(),
    };
    const ORDER: &str = "dgimsuvy";
    let mut seen = String::new();
    for c in flags.chars() {
        if !ORDER.contains(c) || seen.contains(c) {
            return Err(Thrown::new("SyntaxError", format!("Invalid flags supplied to RegExp constructor '{flags}'")));
        }
        seen.push(c);
    }
    if seen.contains('u') && seen.contains('v') {
        return Err(Thrown::new("SyntaxError", format!("Invalid flags supplied to RegExp constructor '{flags}'")));
    }
    let flags: String = ORDER.chars().filter(|c| seen.contains(*c)).collect();
    Ok(Js::RegExp(format!("/{}/{flags}", escape_source(&source))))
}

/// EscapeRegExpPattern as V8 writes `source`: `(?:)` for an empty pattern,
/// a `/` outside a class and line terminators escaped.
fn escape_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".into();
    }
    let mut out = String::new();
    let (mut escaped, mut class) = (false, false);
    for c in source.chars() {
        match c {
            '\n' => out.push_str(if escaped { "n" } else { "\\n" }),
            '\r' => out.push_str(if escaped { "r" } else { "\\r" }),
            '\u{2028}' => out.push_str(if escaped { "u2028" } else { "\\u2028" }),
            '\u{2029}' => out.push_str(if escaped { "u2029" } else { "\\u2029" }),
            '/' if !escaped && !class => out.push_str("\\/"),
            _ => out.push(c),
        }
        if !escaped {
            match c {
                '[' => class = true,
                ']' => class = false,
                _ => {}
            }
        }
        escaped = !escaped && c == '\\';
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_print_as_node_prints_them_in_utc() {
        assert_eq!(iso_string(0.0).as_deref(), Some("1970-01-01T00:00:00.000Z"));
        assert_eq!(iso_string(-1.0).as_deref(), Some("1969-12-31T23:59:59.999Z"));
        assert_eq!(iso_string(8.64e15).as_deref(), Some("+275760-09-13T00:00:00.000Z"));
        assert_eq!(iso_string(-62_198_755_200_000.0).as_deref(), Some("-000001-01-01T00:00:00.000Z"));
        assert_eq!(Js::Date(f64::NAN).iso(), Err(Thrown::new("RangeError", "Invalid time value")));
        assert_eq!(timestamp(&[0, 0, 0, 1]), Js::Date(1000.0));
        assert!(matches!(timestamp(&[1]), Js::Date(t) if t.is_nan()));
    }

    #[test]
    fn bigints_read_as_twos_complement() {
        assert_eq!(bigint(&[0x7f]).unwrap(), Js::BigInt("127".into()));
        assert_eq!(bigint(&[0xff]).unwrap(), Js::BigInt("-1".into()));
        assert_eq!(bigint(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap(), Js::BigInt("18446744073709551616".into()));
        assert_eq!(Js::BigInt("1".into()).to_number(), Err(Thrown::new("TypeError", MIX)));
    }

    #[test]
    fn errors_regexps_and_typed_arrays_print_as_node_prints_them() {
        let arr = |v: Vec<Js>| Js::Array(v);
        assert_eq!(error(&arr(vec![Js::Str("TypeError".into()), Js::Str("bad".into())])).unwrap().to_str(), "TypeError: bad");
        assert_eq!(error(&arr(vec![Js::Str("Custom".into())])).unwrap().to_str(), "Custom");
        assert_eq!(regexp(&arr(vec![Js::Str("a/b".into()), Js::Str("gi".into())])).unwrap().to_str(), "/a\\/b/gi");
        assert_eq!(regexp(&arr(vec![Js::Str("[/]".into()), Js::Str("ig".into())])).unwrap().to_str(), "/[/]/gi");
        assert_eq!(regexp(&arr(vec![Js::Str("".into()), Js::Str("x".into())])).unwrap_err().message, "Invalid flags supplied to RegExp constructor 'x'");
        assert_eq!(typed(&[3, 1, 0, 2, 0]).unwrap().to_str(), "1,2");
        assert_eq!(typed(&[3, 1]).unwrap_err().message, "byte length of Int16Array should be a multiple of 2");
        assert_eq!(typed(&[16]).unwrap().to_str(), "[object ArrayBuffer]");
    }
}
