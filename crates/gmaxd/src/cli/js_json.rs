//! `JSON.parse` for text a client sends (an MCP line, a `gmax serve` body),
//! where it reads what serde refuses: a number past f64's range is
//! `Infinity`, a `\u` escape of a lone surrogate is that UTF-16 unit, and
//! nesting has no limit. Rust strings hold neither, so each stands as a
//! marker string that carries a key drawn at startup, which no client can
//! name: `Infinity` and `-Infinity` are whole marker strings, a lone
//! surrogate is a marker inside a string. Writers put them back as
//! `JSON.stringify` does (`finish`: `null`, `\udXXX`) or as Node's UTF-8
//! output does (`plain`: U+FFFD).
//!
//! Containers deeper than `KEEP_DEPTH` are checked but kept empty, so the
//! value can be cloned, compared, printed and dropped without deep
//! recursion; nothing gmax reads lies that deep.

use serde_json::{Map, Value};
use std::borrow::Cow;
use std::sync::OnceLock;

const KEEP_DEPTH: usize = 64;

/// `JSON.parse(text)`, `None` where it throws.
pub fn parse(text: &str) -> Option<Value> {
    match serde_json::from_str(text) {
        Ok(v) => Some(v),
        Err(_) => Parser { text, bytes: text.as_bytes(), at: 0 }.document(),
    }
}

fn marker() -> &'static str {
    use std::hash::{BuildHasher, Hasher};
    static MARKER: OnceLock<String> = OnceLock::new();
    MARKER.get_or_init(|| format!("\u{fdd0}{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish()))
}

/// The marker string for `Infinity` or `-Infinity`.
pub fn infinity(positive: bool) -> String {
    format!("{}{}", marker(), if positive { "+" } else { "-" })
}

/// The infinity a value holds, when it is one.
pub fn infinity_of(v: &Value) -> Option<f64> {
    match v.as_str()?.strip_prefix(marker())? {
        "+" => Some(f64::INFINITY),
        "-" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// A string as JavaScript's `typeof v === "string"` sees it: an infinity's
/// marker is not one.
pub fn str_of(v: &Value) -> Option<&str> {
    v.as_str().filter(|_| infinity_of(v).is_none())
}

/// zod's name for a value's type (`util.getParsedType`, with
/// `$ZodType`'s naming of a non-finite number by its value).
pub fn type_name(v: Option<&Value>) -> &'static str {
    match v {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        Some(v @ Value::String(_)) => match infinity_of(v) {
            Some(f) if f > 0.0 => "Infinity",
            Some(_) => "-Infinity",
            None => "string",
        },
    }
}

/// A lone surrogate's stand-in inside a string.
fn stand_in(unit: u16) -> String {
    format!("{}u{unit:04x}", marker())
}

/// The UTF-16 units JavaScript holds for a string: each stand-in is its
/// lone surrogate.
pub fn js_units(s: &str) -> Vec<u16> {
    let m = marker();
    let mut units = Vec::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(m) {
        units.extend(rest[..i].encode_utf16());
        let after = &rest[i + m.len()..];
        match after.strip_prefix('u').and_then(|h| h.get(..4)).and_then(|h| u16::from_str_radix(h, 16).ok()) {
            Some(unit) => {
                units.push(unit);
                rest = &after[5..];
            }
            None => {
                units.extend(m.encode_utf16());
                rest = after;
            }
        }
    }
    units.extend(rest.encode_utf16());
    units
}

/// The string for UTF-16 units, a lone surrogate as its stand-in.
pub fn from_js_units(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|c| c.map_or_else(|e| stand_in(e.unpaired_surrogate()), String::from))
        .collect()
}

/// A string's `length`.
pub fn js_length(s: &str) -> usize {
    if s.contains('\u{fdd0}') { js_units(s).len() } else { s.encode_utf16().count() }
}

/// JSON text serde wrote, as `JSON.stringify` writes it: an infinity is
/// `null` and a lone surrogate its `\u` escape.
pub fn finish(text: String) -> String {
    if !text.contains('\u{fdd0}') {
        return text;
    }
    let m = marker();
    text.replace(&format!("\"{m}+\""), "null").replace(&format!("\"{m}-\""), "null").replace(&format!("{m}u"), "\\u")
}

/// Text as Node writes a string to a stream: a lone surrogate is U+FFFD.
pub fn plain(s: &str) -> Cow<'_, str> {
    if !s.contains('\u{fdd0}') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(String::from_utf16_lossy(&js_units(s)))
}

/// An open container: its kind, what it holds so far (nothing past
/// `KEEP_DEPTH`) and an object's pending key.
struct Open {
    object: bool,
    kept: bool,
    items: Vec<Value>,
    map: Map<String, Value>,
    key: String,
}

impl Open {
    fn close(self) -> Value {
        if self.object { Value::Object(self.map) } else { Value::Array(self.items) }
    }
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, b: u8) -> Option<()> {
        self.ws();
        (self.peek()? == b).then(|| self.at += 1)
    }

    /// The whole text as one value, walked without recursion.
    fn document(mut self) -> Option<Value> {
        let mut stack: Vec<Open> = vec![];
        'value: loop {
            self.ws();
            let mut value = match self.peek()? {
                open @ (b'[' | b'{') => {
                    self.at += 1;
                    let object = open == b'{';
                    self.ws();
                    if self.peek() == Some(if object { b'}' } else { b']' }) {
                        self.at += 1;
                        Open { object, kept: true, items: vec![], map: Map::new(), key: String::new() }.close()
                    } else {
                        let key = if object { self.key()? } else { String::new() };
                        stack.push(Open { object, kept: stack.len() < KEEP_DEPTH, items: vec![], map: Map::new(), key });
                        continue 'value;
                    }
                }
                b'"' => Value::String(self.string()?),
                b't' => self.literal("true", Value::Bool(true))?,
                b'f' => self.literal("false", Value::Bool(false))?,
                b'n' => self.literal("null", Value::Null)?,
                _ => self.number()?,
            };
            loop {
                let Some(open) = stack.last_mut() else {
                    self.ws();
                    return (self.at == self.bytes.len()).then_some(value);
                };
                if open.kept {
                    if open.object {
                        open.map.insert(std::mem::take(&mut open.key), value);
                    } else {
                        open.items.push(value);
                    }
                }
                self.ws();
                let next = self.peek()?;
                self.at += 1;
                match next {
                    b',' => {
                        if open.object {
                            open.key = self.key()?;
                        }
                        continue 'value;
                    }
                    b']' if !open.object => {}
                    b'}' if open.object => {}
                    _ => return None,
                }
                value = stack.pop()?.close();
            }
        }
    }

    /// An object key and its colon.
    fn key(&mut self) -> Option<String> {
        self.ws();
        if self.peek()? != b'"' {
            return None;
        }
        let key = self.string()?;
        self.eat(b':')?;
        Some(key)
    }

    fn literal(&mut self, word: &str, v: Value) -> Option<Value> {
        self.text[self.at..].starts_with(word).then(|| {
            self.at += word.len();
            v
        })
    }

    fn hex4(&mut self) -> Option<u16> {
        let h = self.text.get(self.at..self.at + 4).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        self.at += 4;
        u16::from_str_radix(h, 16).ok()
    }

    /// A string token from its opening quote.
    fn string(&mut self) -> Option<String> {
        self.at += 1;
        let mut out = String::new();
        let mut from = self.at;
        loop {
            match self.peek()? {
                b'"' => {
                    out.push_str(&self.text[from..self.at]);
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    out.push_str(&self.text[from..self.at]);
                    self.at += 1;
                    let escape = self.peek()?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let unit = self.hex4()?;
                            let low = (0xd800..0xdc00).contains(&unit) && self.text[self.at..].starts_with("\\u");
                            let pair = low.then(|| {
                                let back = self.at;
                                self.at += 2;
                                match self.hex4() {
                                    Some(l) if (0xdc00..0xe000).contains(&l) => Some(l),
                                    _ => {
                                        self.at = back;
                                        None
                                    }
                                }
                            });
                            match pair.flatten() {
                                Some(l) => out.push_str(&String::from_utf16(&[unit, l]).ok()?),
                                None => match char::from_u32(unit.into()) {
                                    Some(c) => out.push(c),
                                    None => out.push_str(&stand_in(unit)),
                                },
                            }
                        }
                        _ => return None,
                    }
                    from = self.at;
                }
                0..=0x1f => return None,
                _ => self.at += 1,
            }
        }
    }

    /// A number token; past f64's range it is an infinity.
    fn number(&mut self) -> Option<Value> {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')) {
            self.at += 1;
        }
        let token = &self.text[start..self.at];
        let f = json_number(token)?;
        if f.is_infinite() { Some(Value::String(infinity(f > 0.0))) } else { serde_json::from_str(token).ok() }
    }
}

/// A token's value when it is a JSON number: `-?(0|[1-9]\d*)(\.\d+)?([eE][+-]?\d+)?`.
fn json_number(token: &str) -> Option<f64> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let rest = token.strip_prefix('-').unwrap_or(token);
    let int = digits(rest);
    if int == 0 || (int > 1 && rest.starts_with('0')) {
        return None;
    }
    let mut rest = &rest[int..];
    if let Some(frac) = rest.strip_prefix('.') {
        let n = digits(frac);
        if n == 0 {
            return None;
        }
        rest = &frac[n..];
    }
    if let Some(exp) = rest.strip_prefix(['e', 'E']) {
        let exp = exp.strip_prefix(['+', '-']).unwrap_or(exp);
        let n = digits(exp);
        if n == 0 {
            return None;
        }
        rest = &exp[n..];
    }
    if rest.is_empty() { token.parse().ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn walk(text: &str) -> Option<Value> {
        Parser { text, bytes: text.as_bytes(), at: 0 }.document()
    }

    #[test]
    fn the_walk_reads_what_serde_reads() {
        let texts = [
            r#"{"a":[1,2.5,-0,1e3,1E-2,true,false,null],"b":{"c":"x\"\\\/\b\f\n\r\tyé\u00e9\ud83d\ude00"},"a":3}"#,
            " [ ] ",
            "{}",
            r#""s""#,
            "12345678901234567890",
            "-9007199254740993",
            r#"{"x":{"y":[[{}],[]]}}"#,
        ];
        for t in texts {
            assert_eq!(walk(t), Some(serde_json::from_str::<Value>(t).unwrap()), "{t}");
        }
        let bad = [
            "", "[", "[1,]", "{\"a\"}", "{\"a\":1,}", "01", "+1", "1.", ".5", "1e", "\"\\x\"", "\"a\u{1}\"", "[1 2]", "tru", "nul",
            "{\"a\":1}x", "\"\\u12\"", "{1:2}", "\u{feff}1",
        ];
        for t in bad {
            assert!(walk(t).is_none(), "{t:?}");
            assert!(serde_json::from_str::<Value>(t).is_err(), "{t:?}");
        }
    }

    #[test]
    fn infinities_surrogates_and_depth() {
        let v = parse(r#"{"x":1e400,"y":[-1e999],"z":"a\ud800b\udc00\ud83d\ude00","w":"\ud83d\u0041"}"#).unwrap();
        assert_eq!(infinity_of(&v["x"]), Some(f64::INFINITY));
        assert_eq!(type_name(Some(&v["y"][0])), "-Infinity");
        assert_eq!(str_of(&v["x"]), None);
        assert_eq!(js_length(v["z"].as_str().unwrap()), 6);
        assert_eq!(finish(serde_json::to_string(&v).unwrap()), r#"{"x":null,"y":[null],"z":"a\ud800b\udc00😀","w":"\ud83dA"}"#);
        assert_eq!(plain(v["z"].as_str().unwrap()), "a\u{fffd}b\u{fffd}😀");
        assert_eq!(from_js_units(&js_units(v["z"].as_str().unwrap())), v["z"].as_str().unwrap());
        assert!(parse(r#"{"x":+1e400}"#).is_none());
        assert!(parse(r#"{"x":01e400}"#).is_none());
        let deep = format!(r#"{{"x":{}1{},"s":"\ud800"}}"#, "[".repeat(200_000), "]".repeat(200_000));
        let v = parse(&deep).unwrap();
        let mut at = &v["x"];
        let mut depth = 1;
        while let Some(inner) = at.as_array().and_then(|a| a.first()) {
            at = inner;
            depth += 1;
        }
        assert_eq!((depth, at.clone()), (KEEP_DEPTH, json!([])));
        assert!(parse(&format!("{}1,{}", "[".repeat(300), "]".repeat(300))).is_none());
    }
}
