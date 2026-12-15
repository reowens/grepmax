//! Reading a watcher store entry. The daemon's entries are flat records,
//! which `codec::decode_value` reads whole. A standalone watcher's carry a
//! nested `indexState`, which it refuses; for those the leading fields
//! (`pid`, `projectRoot`, `startTime`, `status`, ...) are read up to the
//! first value that is not a scalar, enough for the startup check.

use super::WatcherInfo;
use crate::meta::codec::{self, Decoded, JsValue, Key};

fn inflate(stored: &[u8]) -> Option<Vec<u8>> {
    match codec::decompress(stored, lmdb_js_sys::DICT) {
        Ok(Some(inflated)) => Some(inflated),
        Ok(None) => Some(stored.to_vec()),
        Err(_) => None,
    }
}

/// The entry at `key`, fields in stored order; `None` when the value is not
/// an object. Its root is its `projectRoot`, which every entry is keyed by,
/// since a long root an older gmax wrote with a character 0 to 4 reads back
/// as an array or as another string (Node's `rootOf`); else the key when it
/// is a string, else `None`.
pub fn entry(key: &[u8], stored: &[u8]) -> Option<WatcherInfo> {
    let bytes = inflate(stored)?;
    let (fields, complete) = match codec::decode_value(&bytes) {
        Ok(Decoded::Object(fields)) => (fields, true),
        Ok(Decoded::Scalar(_)) => return None,
        Err(_) => (leading_fields(&bytes)?, false),
    };
    let root = fields.iter().find(|(k, _)| k == "projectRoot").and_then(|(_, v)| match v {
        JsValue::Str(s) => Some(s.clone()),
        _ => None,
    });
    let key = match (root, codec::decode_key(key)) {
        (Some(root), _) => root,
        (None, Key::Str(key)) => key,
        (None, _) => return None,
    };
    let (nested, unread) = match complete {
        true => (None, None),
        false => read_nested(stored).map_or_else(|e| (None, e), |v| (Some(v), None)),
    };
    Some(WatcherInfo { key, fields, complete, nested, unread })
}

/// The value decodes whole, so writing it back loses nothing.
pub fn complete(stored: &[u8]) -> bool {
    inflate(stored).is_some_and(|b| matches!(codec::decode_value(&b), Ok(Decoded::Object(_))))
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    /// A read ran past the end of the value.
    short: bool,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        self.short |= end.is_none();
        let end = end?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Some(s)
    }

    fn be(&mut self, n: usize) -> Option<u64> {
        Some(self.take(n)?.iter().fold(0u64, |a, &b| a << 8 | b as u64))
    }

    fn str_len(&mut self, b: u8) -> Option<usize> {
        match b {
            0xa0..=0xbf => Some((b & 0x1f) as usize),
            0xd9 => self.be(1).map(|n| n as usize),
            0xda => self.be(2).map(|n| n as usize),
            0xdb => self.be(4).map(|n| n as usize),
            _ => None,
        }
    }

    fn string(&mut self) -> Option<String> {
        let b = self.take(1)?[0];
        let n = self.str_len(b)?;
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }

    /// A scalar as msgpackr writes one; `None` at anything else.
    fn scalar(&mut self) -> Option<JsValue> {
        let b = self.take(1)?[0];
        if let Some(n) = self.str_len(b) {
            return String::from_utf8(self.take(n)?.to_vec()).ok().map(JsValue::Str);
        }
        Some(match b {
            0x00..=0x3f => JsValue::Number(b as f64),
            0xe0..=0xff => JsValue::Number(b as i8 as f64),
            0xc0 => JsValue::Null,
            0xc2 => JsValue::Bool(false),
            0xc3 => JsValue::Bool(true),
            0xca => JsValue::Number(f32::from_bits(self.be(4)? as u32) as f64),
            0xcb => JsValue::Number(f64::from_bits(self.be(8)?)),
            0xcc => JsValue::Number(self.be(1)? as f64),
            0xcd => JsValue::Number(self.be(2)? as f64),
            0xce => JsValue::Number(self.be(4)? as f64),
            0xcf => JsValue::Number(self.be(8)? as f64),
            0xd0 => JsValue::Number(self.be(1)? as u8 as i8 as f64),
            0xd1 => JsValue::Number(self.be(2)? as u16 as i16 as f64),
            0xd2 => JsValue::Number(self.be(4)? as u32 as i32 as f64),
            0xd3 => JsValue::Number(self.be(8)? as i64 as f64),
            0xd4 if self.take(2)? == [0, 0] => JsValue::Undefined,
            _ => return None,
        })
    }
}

/// A record (`d4 72 <id>`, its names, then its values) read up to its first
/// value that is not a scalar; `None` when it is not a record.
pub(super) fn leading_fields(bytes: &[u8]) -> Option<Vec<(String, JsValue)>> {
    let mut r = Reader { buf: bytes, pos: 0, short: false };
    let head = r.take(3)?;
    if head[0] != 0xd4 || head[1] != 0x72 || !(0x40..=0x7f).contains(&head[2]) {
        return None;
    }
    let b = r.take(1)?[0];
    let n = match b {
        0x90..=0x9f => (b & 0x0f) as usize,
        0xdc => r.be(2)? as usize,
        0xdd => r.be(4)? as usize,
        _ => return None,
    };
    let names = (0..n).map(|_| r.string()).collect::<Option<Vec<_>>>()?;
    let mut out = Vec::new();
    for name in names {
        match r.scalar() {
            Some(v) => out.push((name, v)),
            None => break,
        }
    }
    Some(out)
}

/// A whole value as msgpackr reads it, nested records included (each
/// `d4 72 <id>` defines the next record inline, as a `pack` with no shared
/// structures writes them); `None` at anything it does not read.
#[cfg(test)]
pub fn nested(stored: &[u8]) -> Option<serde_json::Value> {
    read_nested(stored).ok()
}

/// [`nested`], or why not: msgpackr's own message where its `unpack` throws
/// on the value too (`Some`), `None` where it reads what this reader does
/// not (an extension it knows, such as a Date).
pub fn read_nested(stored: &[u8]) -> Result<serde_json::Value, Option<String>> {
    let bytes = inflate(stored).ok_or(None)?;
    let mut d = Nested { r: Reader { buf: &bytes, pos: 0, short: false }, structures: vec![None; 64], unknown: None };
    match d.value() {
        Some(v) if d.r.pos == bytes.len() => Ok(v),
        Some(v) => {
            let view: Vec<u16> = crate::cli::out::json_stringify(&v).encode_utf16().take(100).collect();
            Err(Some(format!("Data read, but end of buffer not reached {}", String::from_utf16_lossy(&view))))
        }
        None if d.unknown.is_some() => Err(d.unknown),
        None => Err(d.r.short.then(|| "Unexpected end of MessagePack data".to_string())),
    }
}

/// msgpackr's built-in extensions (`currentExtensions`), which it reads
/// into values this reader has no form for.
const KNOWN_EXTENSIONS: [u8; 10] = [0x00, 0x42, 0x62, 0x65, 0x69, 0x70, 0x73, 0x74, 0x78, 0xff];

struct Nested<'a> {
    r: Reader<'a>,
    structures: Vec<Option<Vec<String>>>,
    /// The error msgpackr throws at an extension type it does not know.
    unknown: Option<String>,
}

impl Nested<'_> {
    fn count(&mut self, b: u8, fix: u8, wide: u8) -> Option<usize> {
        match b {
            _ if b & 0xf0 == fix => Some((b & 0x0f) as usize),
            _ if b == wide => self.r.be(2).map(|n| n as usize),
            _ if b == wide + 1 => self.r.be(4).map(|n| n as usize),
            _ => None,
        }
    }

    fn record(&mut self, slot: usize) -> Option<serde_json::Value> {
        let names = self.structures[slot].clone()?;
        let mut out = serde_json::Map::new();
        for name in names {
            let v = self.value()?;
            out.insert(name, v);
        }
        Some(serde_json::Value::Object(out))
    }

    fn value(&mut self) -> Option<serde_json::Value> {
        use serde_json::Value;
        let Some(&b) = self.r.buf.get(self.r.pos) else {
            self.r.short = true;
            return None;
        };
        match b {
            0x40..=0x7f if self.structures[(b & 0x3f) as usize].is_some() => {
                self.r.pos += 1;
                self.record((b & 0x3f) as usize)
            }
            // A record id with no structure reads as its own number.
            0x40..=0x7f => {
                self.r.pos += 1;
                Some(Value::from(b))
            }
            // "Never used": msgpackr's `C1` object, which prints as
            // `[object Object]`, as an empty object does.
            0xc1 => {
                self.r.pos += 1;
                Some(Value::Object(serde_json::Map::new()))
            }
            // A Buffer, which prints as its bytes read as UTF-8.
            0xc4..=0xc6 => {
                self.r.pos += 1;
                let n = self.r.be(1 << (b - 0xc4))? as usize;
                Some(Value::String(String::from_utf8_lossy(self.r.take(n)?).into_owned()))
            }
            0xd4 if self.r.buf.get(self.r.pos + 1) == Some(&0x72) => {
                let id = self.r.take(3)?[2];
                if !(0x40..=0x7f).contains(&id) {
                    return None;
                }
                let head = self.r.take(1)?[0];
                let n = self.count(head, 0x90, 0xdc)?;
                let names = (0..n).map(|_| self.r.string()).collect::<Option<Vec<_>>>()?;
                self.structures[(id & 0x3f) as usize] = Some(names);
                self.record((id & 0x3f) as usize)
            }
            // An extension: msgpackr throws at a type it does not know
            // (`undefined`, `d4 00 00`, is read below).
            0xc7..=0xc9 | 0xd4..=0xd8 if !(b == 0xd4 && self.r.buf.get(self.r.pos + 1) == Some(&0)) => {
                self.r.pos += 1;
                let fixed = b >= 0xd4;
                if !fixed {
                    self.r.be(1 << (b - 0xc7))?;
                }
                let t = self.r.take(1)?[0];
                if !KNOWN_EXTENSIONS.contains(&t) && !(b == 0xd5 && t == 0x72) {
                    let what = if b == 0xd4 { "Unknown extension" } else { "Unknown extension type" };
                    self.unknown = Some(format!("{what} {t}"));
                }
                None
            }
            0x80..=0x8f | 0xde | 0xdf => {
                self.r.pos += 1;
                let n = self.count(b, 0x80, 0xde)?;
                let mut out = serde_json::Map::new();
                for _ in 0..n {
                    let Value::String(k) = self.value()? else { return None };
                    let v = self.value()?;
                    out.insert(k, v);
                }
                Some(Value::Object(out))
            }
            0x90..=0x9f | 0xdc | 0xdd => {
                self.r.pos += 1;
                let n = self.count(b, 0x90, 0xdc)?;
                (0..n).map(|_| self.value()).collect::<Option<Vec<_>>>().map(Value::Array)
            }
            _ => Some(match self.r.scalar()? {
                // `undefined` has no JSON form; a field holding it reads as absent.
                JsValue::Undefined | JsValue::Null => Value::Null,
                JsValue::Bool(v) => Value::Bool(v),
                JsValue::Number(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 => Value::from(n as i64),
                JsValue::Number(n) => serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number),
                JsValue::Str(s) => Value::String(s),
            }),
        }
    }
}
