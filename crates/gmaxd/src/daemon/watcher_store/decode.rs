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
    let nested = if complete { None } else { nested(stored) };
    Some(WatcherInfo { key, fields, complete, nested })
}

/// The value decodes whole, so writing it back loses nothing.
pub fn complete(stored: &[u8]) -> bool {
    inflate(stored).is_some_and(|b| matches!(codec::decode_value(&b), Ok(Decoded::Object(_))))
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len())?;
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
    let mut r = Reader { buf: bytes, pos: 0 };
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
pub fn nested(stored: &[u8]) -> Option<serde_json::Value> {
    let bytes = inflate(stored)?;
    let mut d = Nested { r: Reader { buf: &bytes, pos: 0 }, structures: vec![None; 64] };
    let v = d.value()?;
    (d.r.pos == bytes.len()).then_some(v)
}

struct Nested<'a> {
    r: Reader<'a>,
    structures: Vec<Option<Vec<String>>>,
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
        let b = *self.r.buf.get(self.r.pos)?;
        match b {
            0x40..=0x7f if self.structures[(b & 0x3f) as usize].is_some() => {
                self.r.pos += 1;
                self.record((b & 0x3f) as usize)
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
