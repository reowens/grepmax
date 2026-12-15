//! Reading a watcher store entry. The daemon's entries are flat records,
//! which `codec::decode_value` reads whole. A standalone watcher's carry a
//! nested `indexState`, which it refuses; for those the leading fields
//! (`pid`, `projectRoot`, `startTime`, `status`, ...) are read up to the
//! first value that is not a scalar, enough for the startup check, and the
//! whole value is read as msgpackr reads it ([`read_nested`]), its built-in
//! extensions included (`super::js`).

use super::WatcherInfo;
use super::js::{self, Js, Thrown};
use crate::meta::codec::{self, Decoded, JsValue, Key};
use std::collections::HashMap;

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
    let (nested, unread) = match complete {
        true => (None, None),
        false => read_nested(stored).map_or_else(|e| (None, e), |v| (Some(v), None)),
    };
    let root = match nested.as_ref().map(|v| v.get("projectRoot")) {
        Some(Js::Str(s)) => Some(s.clone()),
        Some(_) => None,
        None => fields.iter().find(|(k, _)| k == "projectRoot").and_then(|(_, v)| match v {
            JsValue::Str(s) => Some(s.clone()),
            _ => None,
        }),
    };
    let key = match (root, codec::decode_key(key)) {
        (Some(root), _) => root,
        (None, Key::Str(key)) => key,
        (None, _) => return None,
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
/// structures writes them), as JSON; `None` where it throws.
#[cfg(test)]
pub fn nested(stored: &[u8]) -> Option<serde_json::Value> {
    read_nested(stored).ok().map(|v| v.to_json())
}

/// The value as msgpackr's `unpack` gives it, its built-in extensions read
/// (`super::js`), or what it throws: its error's line where Node's read
/// throws too (`Some`), `None` where the stored bytes do not inflate.
pub fn read_nested(stored: &[u8]) -> Result<Js, Option<String>> {
    let bytes = inflate(stored).ok_or(None)?;
    let mut d = Nested { r: Reader { buf: &bytes, pos: 0, short: false }, structures: vec![None; 64], thrown: None, bundle: None, refs: HashMap::new() };
    let read = d.value();
    if let Some(bundle) = d.bundle.take() {
        d.r.pos = bundle.after;
    }
    match read {
        Some(v) if d.r.pos == bytes.len() => Ok(v),
        Some(v) => {
            let view: Vec<u16> = crate::cli::out::json_stringify(&v.to_json()).encode_utf16().take(100).collect();
            Err(Some(format!("Error: Data read, but end of buffer not reached {}", String::from_utf16_lossy(&view))))
        }
        None => Err(Some(match d.thrown {
            Some(t) => t.line(),
            None => "Error: Unexpected end of MessagePack data".to_string(),
        })),
    }
}

/// msgpackr's string bundle (extension 0x62): the 2 strings after the body
/// that `c1 <n>` takes its strings from, by UTF-16 units, and where the
/// read ends once the value is read.
struct Bundle {
    strings: [Vec<u16>; 2],
    taken: [usize; 2],
    after: usize,
}

struct Nested<'a> {
    r: Reader<'a>,
    structures: Vec<Option<Vec<String>>>,
    /// What msgpackr throws, where it throws.
    thrown: Option<Thrown>,
    bundle: Option<Bundle>,
    /// The structured clone ids (extension 0x69) read so far; `None` for
    /// one whose value is still being read.
    refs: HashMap<u32, Option<Js>>,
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

    fn throw(&mut self, t: Thrown) -> Option<Js> {
        self.thrown = Some(t);
        None
    }

    fn record(&mut self, slot: usize) -> Option<Js> {
        let names = self.structures[slot].clone()?;
        let mut out = Vec::new();
        for name in names {
            let v = self.value()?;
            set(&mut out, name, v);
        }
        Some(Js::Object(out))
    }

    fn value(&mut self) -> Option<Js> {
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
                Some(Js::Number(f64::from(b)))
            }
            // "Never used": msgpackr's `C1` object, which prints as
            // `[object Object]`; inside a string bundle, a bundled string.
            0xc1 => {
                self.r.pos += 1;
                if self.bundle.is_none() {
                    return Some(Js::Object(vec![]));
                }
                let n = self.value()?.to_number().unwrap_or(f64::NAN);
                let bundle = self.bundle.as_mut()?;
                let (i, len) = if n > 0.0 { (1, n as usize) } else { (0, (-n) as usize) };
                let start = bundle.taken[i].min(bundle.strings[i].len());
                let end = (start + len).min(bundle.strings[i].len());
                bundle.taken[i] += len;
                Some(Js::Str(String::from_utf16_lossy(&bundle.strings[i][start..end])))
            }
            0xc4..=0xc6 => {
                self.r.pos += 1;
                let n = self.r.be(1 << (b - 0xc4))? as usize;
                Some(Js::Buffer(self.r.take(n)?.to_vec()))
            }
            0xd4 if self.r.buf.get(self.r.pos + 1) == Some(&0x72) => {
                let id = self.r.take(3)?[2];
                let head = self.r.take(1)?[0];
                let n = self.count(head, 0x90, 0xdc)?;
                let names = (0..n).map(|_| self.r.string()).collect::<Option<Vec<_>>>()?;
                self.structures[(id & 0x3f) as usize] = Some(names);
                self.record((id & 0x3f) as usize)
            }
            0xc7..=0xc9 | 0xd4..=0xd8 => {
                self.r.pos += 1;
                let len = match b {
                    0xd4..=0xd8 => 1usize << (b - 0xd4),
                    _ => self.r.be(1 << (b - 0xc7))? as usize,
                };
                let t = self.r.take(1)?[0];
                self.extension(b, t, len)
            }
            0x80..=0x8f | 0xde | 0xdf => {
                self.r.pos += 1;
                let n = self.count(b, 0x80, 0xde)?;
                let mut out = Vec::new();
                for _ in 0..n {
                    let k = self.value()?;
                    let v = self.value()?;
                    // `safeKey`: a key that is not a string is printed.
                    let k = match k {
                        Js::Str(s) if s == "__proto__" => "__proto_".to_string(),
                        k => k.to_str(),
                    };
                    set(&mut out, k, v);
                }
                Some(Js::Object(out))
            }
            0x90..=0x9f | 0xdc | 0xdd => {
                self.r.pos += 1;
                let n = self.count(b, 0x90, 0xdc)?;
                (0..n).map(|_| self.value()).collect::<Option<Vec<_>>>().map(Js::Array)
            }
            _ => match self.r.scalar()? {
                JsValue::Undefined => Some(Js::Undefined),
                JsValue::Null => Some(Js::Null),
                JsValue::Bool(v) => Some(Js::Bool(v)),
                JsValue::Number(n) => Some(Js::Number(n)),
                JsValue::Str(s) => Some(Js::Str(s)),
            },
        }
    }

    /// An extension of type `t` whose `len` data bytes follow (`readExt`;
    /// for a fixext 1, the `d4` branch): msgpackr's built-in extensions,
    /// some of which read the value after the data.
    fn extension(&mut self, head: u8, t: u8, len: usize) -> Option<Js> {
        // `undefined` (type 0) skips its data without reading it.
        if t == 0 {
            self.r.take(len)?;
            return Some(Js::Undefined);
        }
        if head == 0xd5 && t == 0x72 {
            // A 2-byte record definition: `d5 72 <id> <high id>`.
            let id = self.r.take(2)?[0];
            let head = self.r.take(1)?[0];
            let n = self.count(head, 0x90, 0xdc)?;
            let names = (0..n).map(|_| self.r.string()).collect::<Option<Vec<_>>>()?;
            self.structures[(id & 0x3f) as usize] = Some(names);
            return self.record((id & 0x3f) as usize);
        }
        if !KNOWN_EXTENSIONS.contains(&t) {
            let what = if head == 0xd4 { "Unknown extension" } else { "Unknown extension type" };
            return self.throw(Thrown::new("Error", format!("{what} {t}")));
        }
        let data = self.r.take(len)?.to_vec();
        let last4 = |d: &[u8]| d.len().checked_sub(4).map_or(0, |i| u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]));
        let done = |s: &mut Self, r: Result<Js, Thrown>| match r {
            Ok(v) => Some(v),
            Err(t) => s.throw(t),
        };
        match t {
            0xff => Some(js::timestamp(&data)),
            0x42 => {
                let r = js::bigint(&data);
                done(self, r)
            }
            0x74 => {
                let r = js::typed(&data);
                done(self, r)
            }
            0x73 => {
                let v = self.value()?;
                Some(Js::Set(match v {
                    Js::Array(items) | Js::Set(items) => items,
                    Js::Str(s) => s.encode_utf16().map(|u| Js::Str(String::from_utf16_lossy(&[u]))).collect(),
                    Js::Typed(items) => items.into_iter().map(Js::Str).collect(),
                    Js::Undefined | Js::Null => vec![],
                    other => {
                        let what = iter_name(&other);
                        return self.throw(Thrown::new("TypeError", format!("{what} is not iterable (cannot read property Symbol(Symbol.iterator))")));
                    }
                }))
            }
            0x65 => {
                let v = self.value()?;
                let r = js::error(&v);
                done(self, r)
            }
            0x78 => {
                let v = self.value()?;
                let r = js::regexp(&v);
                done(self, r)
            }
            0x69 => {
                let id = last4(&data);
                self.refs.insert(id, None);
                let v = self.value()?;
                self.refs.insert(id, Some(v.clone()));
                Some(v)
            }
            0x70 => match self.refs.get(&last4(&data)) {
                Some(Some(v)) => Some(v.clone()),
                // A pointer into the value still being read: the placeholder
                // it fills in later.
                Some(None) => Some(Js::Object(vec![])),
                None => self.throw(Thrown::new("TypeError", "Cannot set properties of undefined (setting 'used')")),
            },
            0x62 => {
                let at = |i: usize| u32::from(data.get(i).copied().unwrap_or(0));
                let size = ((at(0) << 24) + (at(1) << 16) + (at(2) << 8) + at(3)) as usize;
                let body = self.r.pos;
                self.r.pos = (body + size).checked_sub(data.len())?;
                let first = self.r.string()?.encode_utf16().collect();
                let second = self.r.string()?.encode_utf16().collect();
                self.bundle = Some(Bundle { strings: [first, second], taken: [0, 0], after: self.r.pos });
                self.r.pos = body;
                self.value()
            }
            _ => None,
        }
    }
}

/// An object's field set as JavaScript sets it: a name already there keeps
/// its place and takes the new value.
fn set(fields: &mut Vec<(String, Js)>, name: String, v: Js) {
    match fields.iter_mut().find(|(k, _)| *k == name) {
        Some(slot) => slot.1 = v,
        None => fields.push((name, v)),
    }
}

/// How V8 names a value that is not iterable in its TypeError.
fn iter_name(v: &Js) -> String {
    match v {
        Js::Number(_) => format!("number {}", v.to_str()),
        Js::Bool(_) => format!("boolean {}", v.to_str()),
        Js::BigInt(_) => format!("bigint {}", v.to_str()),
        _ => "object".to_string(),
    }
}

/// msgpackr's built-in extensions (`currentExtensions`).
const KNOWN_EXTENSIONS: [u8; 10] = [0x00, 0x42, 0x62, 0x65, 0x69, 0x70, 0x73, 0x74, 0x78, 0xff];
