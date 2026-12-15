//! What lmdb-js stores for MetaCache: ordered-binary keys (ordered-binary
//! 1.6.3), LZ4 value compression (lmdb-js 3.5.12) and msgpackr 1.12.1 values
//! with its record extension and no shared structures.

use anyhow::{Result, anyhow, bail};

/// lmdb-js's `DEFAULT_MAX_KEY_SIZE` (open.js): a longer key is refused.
pub const MAX_KEY_SIZE: usize = 1978;
/// lmdb-js's default compression `threshold`: a value this long or longer is
/// LZ4-compressed before it is stored.
pub const COMPRESSION_THRESHOLD: usize = 1000;

/// A field value as msgpackr round-trips it. JS has one number type, so every
/// msgpack integer and float decodes to `Number`; encoding picks the wire form
/// from the value as msgpackr does.
#[derive(Debug, Clone, PartialEq)]
pub enum JsValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
}

/// A decoded MetaCache value: an object (a record or a map, fields in wire
/// order) or a scalar such as the `true` refresh marker.
#[derive(Debug, Clone, PartialEq)]
pub enum Decoded {
    Object(Vec<(String, JsValue)>),
    Scalar(JsValue),
}

/// A key as ordered-binary decodes it: a string, or an array of strings
/// joined by 0 bytes. Other key types come back as `Other` with the bytes.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Str(String),
    Parts(Vec<String>),
    Other(Vec<u8>),
}

/// ordered-binary `writeKey` for a string: a 27 prefix when the first UTF-16
/// unit is below 28 (or the string is empty); under 64 UTF-16 units each
/// character 0..=4 is escaped as `4, c`, at 64 or more the UTF-8 is written
/// as is (its `utf8Write` path).
pub fn write_key_string(s: &str, out: &mut Vec<u8>) {
    let units = s.encode_utf16().count();
    match s.encode_utf16().next() {
        Some(c) if c >= 28 => {}
        _ => out.push(27),
    }
    if units < 0x40 {
        for b in s.bytes() {
            if b <= 4 {
                out.push(4);
            }
            out.push(b);
        }
    } else {
        out.extend_from_slice(s.as_bytes());
    }
}

/// A MetaCache or watcher store key string: `write_key_string` with each
/// character 0..=4 escaped at any length. ordered-binary writes 64 or more
/// UTF-16 units unescaped, which reads back as another key, so Node escapes
/// those itself (`lmdbKey` in store/lmdb-key.ts) and stores the short form.
pub fn write_meta_key_string(s: &str, out: &mut Vec<u8>) {
    match s.encode_utf16().next() {
        Some(c) if c >= 28 => {}
        _ => out.push(27),
    }
    for b in s.bytes() {
        if b <= 4 {
            out.push(4);
        }
        out.push(b);
    }
}

/// The key bytes lmdb-js writes for a string, refused as lmdb-js refuses one
/// longer than `MAX_KEY_SIZE`. The empty string is the 27 prefix alone.
/// MetaCache and the watcher store key with `meta_key`; these are the bytes
/// an older gmax wrote (`legacy_meta_key`).
pub fn encode_key(path: &str) -> Result<Vec<u8>> {
    encode_key_parts(&[path])
}

/// An array key: each part written in turn, separated by a 0 byte.
pub fn encode_key_parts(parts: &[&str]) -> Result<Vec<u8>> {
    join_key_parts(parts, write_key_string)
}

/// The MetaCache key for a file path, and the watcher store's for a
/// project root.
pub fn meta_key(path: &str) -> Result<Vec<u8>> {
    meta_key_parts(&[path])
}

/// A MetaCache array key, such as the refresh marker's.
pub fn meta_key_parts(parts: &[&str]) -> Result<Vec<u8>> {
    join_key_parts(parts, write_meta_key_string)
}

/// The key an older gmax wrote for a long path or root holding a character
/// 0 to 4, which reads back as another key. `None` for any other string, and
/// for one holding a 4 before a 0 to 4, whose bytes can be another string's
/// `meta_key` (Node's `legacyLmdbKey`).
pub fn legacy_meta_key(path: &str) -> Option<Vec<u8>> {
    let b = path.as_bytes();
    if path.encode_utf16().count() < 0x40 || !b.iter().any(|&c| c <= 4) {
        return None;
    }
    if b.windows(2).any(|w| w[0] == 4 && w[1] <= 4) {
        return None;
    }
    encode_key(path).ok()
}

fn join_key_parts(parts: &[&str], write: fn(&str, &mut Vec<u8>)) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push(0);
        }
        write(p, &mut out);
    }
    if out.is_empty() {
        bail!("Invalid key or zero length key is not allowed in LMDB");
    }
    if out.len() > MAX_KEY_SIZE {
        bail!("Key size is larger than the maximum key size ({MAX_KEY_SIZE})");
    }
    Ok(out)
}

/// ordered-binary `readKey` as far as MetaCache keys need it: a string, an
/// array of strings, or anything else as `Other`. A part starting at byte 24
/// or above is a string (a leading 27 is skipped); it ends at the first byte
/// 0 to 3, and byte 4 takes the next byte as a character code. A 0 after a
/// string separates the next part (a trailing 0 ends the key); 1 to 3 after
/// a string start a part that is not a string. Keys of 64 or more UTF-16
/// units are written unescaped, so Node reads one holding a byte 1 to 3 as
/// an array and drops a byte 4; this reads them the same way.
pub fn decode_key(bytes: &[u8]) -> Key {
    let mut parts = Vec::new();
    let mut pos = 0;
    let end = bytes.len();
    loop {
        let Some(&control) = bytes.get(pos) else { return Key::Other(bytes.to_vec()) };
        if control < 24 {
            return Key::Other(bytes.to_vec());
        }
        if control == 27 {
            pos += 1;
        }
        let Some((s, next)) = read_key_string(bytes, pos) else { return Key::Other(bytes.to_vec()) };
        parts.push(s);
        // `next` is the terminator's index, or `end` when the string ran out.
        pos = next;
        if pos < end && bytes[pos] == 0 {
            pos += 1;
        }
        if pos >= end {
            break;
        }
    }
    if parts.len() == 1 { Key::Str(parts.pop().unwrap()) } else { Key::Parts(parts) }
}

/// ordered-binary's string builder from `pos`: UTF-16 units until a byte 0
/// to 3 or the end. Returns the string and the index it stopped at. A
/// sequence that is not UTF-8, or a lone surrogate, is `None`.
fn read_key_string(bytes: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut units: Vec<u16> = Vec::new();
    while pos < bytes.len() {
        let b = bytes[pos];
        if b < 4 {
            break;
        }
        if b == 4 {
            // `v = source[position++]`: the next byte is a code unit as is.
            pos += 1;
            match bytes.get(pos) {
                Some(&c) => {
                    units.push(c as u16);
                    pos += 1;
                }
                // Past the end it reads the 0 `readStringSafely` puts there.
                None => {
                    units.push(0);
                    break;
                }
            }
            continue;
        }
        if b < 0x80 {
            units.push(b as u16);
            pos += 1;
            continue;
        }
        let len = match b {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return None,
        };
        let ch = std::str::from_utf8(bytes.get(pos..pos + len)?).ok()?.chars().next()?;
        let mut buf = [0u16; 2];
        units.extend_from_slice(ch.encode_utf16(&mut buf));
        pos += len;
    }
    Some((String::from_utf16(&units).ok()?, pos.min(bytes.len())))
}

/// lmdb-js `compression: true` on read: a value starting 254 (24-bit length)
/// or 255 (48-bit length) is LZ4 block data against the dictionary, trimmed
/// to a multiple of 8 bytes.
pub fn decompress(stored: &[u8], dict: &[u8]) -> Result<Option<Vec<u8>>> {
    let (len, header) = match stored.first() {
        Some(254) if stored.len() >= 4 => {
            ((stored[1] as usize) << 16 | (stored[2] as usize) << 8 | stored[3] as usize, 4)
        }
        Some(255) if stored.len() >= 8 => (stored[2..8].iter().fold(0usize, |n, &b| n << 8 | b as usize), 8),
        _ => return Ok(None),
    };
    let dict = &dict[..dict.len() & !7];
    let out =
        lz4_flex::block::decompress_with_dict(&stored[header..], len, dict).map_err(|e| anyhow!("lz4: {e}"))?;
    Ok(Some(out))
}

/// lmdb-js `compression: true` on write (`Compression::compress`, start
/// offset 0): a value of [`COMPRESSION_THRESHOLD`] bytes or more, or one
/// whose first byte is 250 or above, is stored as 254 and a 24-bit length
/// (255 and a 48-bit length from 16 MiB) then its LZ4 block against the
/// dictionary, trimmed to a multiple of 8 bytes; any other value as it is.
pub fn compress(value: &[u8], dict: &[u8]) -> Result<Vec<u8>> {
    if value.len() < COMPRESSION_THRESHOLD && value.first().is_none_or(|&b| b < 250) {
        return Ok(value.to_vec());
    }
    let block = lmdb_js_sys::lz4_compress(&dict[..dict.len() & !7], value)
        .ok_or_else(|| anyhow!("lz4 could not compress a value of {} bytes", value.len()))?;
    let n = value.len() as u64;
    let mut out = if n >= 0x100_0000 {
        let mut h = vec![255, 0];
        h.extend_from_slice(&n.to_be_bytes()[2..]);
        h
    } else {
        vec![254, (n >> 16) as u8, (n >> 8) as u8, n as u8]
    };
    out.extend_from_slice(&block);
    Ok(out)
}

/// msgpackr's encoder for a flat object with `useRecords` on and no shared
/// structures: each `pack` starts its record ids at 0x40, so every value
/// carries its own definition, `d4 72 40`, the field names as an array, then
/// the values in that order.
pub fn encode_record(fields: &[(String, JsValue)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(&[0xd4, 0x72, 0x40]);
    write_array_header(fields.len(), &mut out);
    for (name, _) in fields {
        write_str(name, &mut out);
    }
    for (_, value) in fields {
        write_value(value, &mut out);
    }
    out
}

/// A field of a record whose values may be records of their own: the
/// watcher store's per-project entries, whose `indexState` nests.
#[derive(Debug, Clone, PartialEq)]
pub enum Packed {
    Scalar(JsValue),
    Record(Vec<(String, Packed)>),
}

/// [`encode_record`] for nested records, as 1 msgpackr `pack` writes them:
/// each key list not seen before in the value takes the next record id from
/// 0x40 with its definition inline (`d4 72 <id>`, the names), and one seen
/// before is its id byte alone. A record of scalars only encodes as
/// [`encode_record`] does.
pub fn encode_nested(fields: &[(String, Packed)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write_nested(fields, &mut Vec::new(), &mut out);
    out
}

fn write_nested<'a>(fields: &'a [(String, Packed)], ids: &mut Vec<Vec<&'a str>>, out: &mut Vec<u8>) {
    let names: Vec<&str> = fields.iter().map(|(k, _)| k.as_str()).collect();
    match ids.iter().position(|n| *n == names) {
        Some(i) => out.push(0x40 + i as u8),
        None => {
            out.extend_from_slice(&[0xd4, 0x72, 0x40 + ids.len() as u8]);
            write_array_header(names.len(), out);
            for name in &names {
                write_str(name, out);
            }
            ids.push(names);
        }
    }
    for (_, value) in fields {
        match value {
            Packed::Scalar(v) => write_value(v, out),
            Packed::Record(r) => write_nested(r, ids, out),
        }
    }
}

pub fn encode_scalar(value: &JsValue) -> Vec<u8> {
    let mut out = Vec::new();
    write_value(value, &mut out);
    out
}

fn write_array_header(n: usize, out: &mut Vec<u8>) {
    if n < 0x10 {
        out.push(0x90 | n as u8);
    } else if n < 0x10000 {
        out.push(0xdc);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0xdd);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    let n = s.len();
    if n < 0x20 {
        out.push(0xa0 | n as u8);
    } else if n < 0x100 {
        out.extend_from_slice(&[0xd9, n as u8]);
    } else if n < 0x10000 {
        out.push(0xda);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(0xdb);
        out.extend_from_slice(&(n as u32).to_be_bytes());
    }
    out.extend_from_slice(s.as_bytes());
}

/// msgpackr's number rule (`pack`, `type === 'number'`): an integer in
/// [0, 2^32) is a fixint below 0x40 (0x40..=0x7f name records) or uint8, 16
/// or 32; an integer in [-2^31, 0) is a negative fixint or int8, 16 or 32;
/// anything else is float64. -0 passes `value >>> 0 === value` and is 0.
fn write_number(v: f64, out: &mut Vec<u8>) {
    if v.fract() == 0.0 && (0.0..4294967296.0).contains(&v) {
        let u = v as u32;
        if u < 0x40 {
            out.push(u as u8);
        } else if u < 0x100 {
            out.extend_from_slice(&[0xcc, u as u8]);
        } else if u < 0x10000 {
            out.push(0xcd);
            out.extend_from_slice(&(u as u16).to_be_bytes());
        } else {
            out.push(0xce);
            out.extend_from_slice(&u.to_be_bytes());
        }
    } else if v.fract() == 0.0 && (-2147483648.0..0.0).contains(&v) {
        let i = v as i32;
        if i >= -0x20 {
            out.push(i as i8 as u8);
        } else if i >= -0x80 {
            out.extend_from_slice(&[0xd0, i as i8 as u8]);
        } else if i >= -0x8000 {
            out.push(0xd1);
            out.extend_from_slice(&(i as i16).to_be_bytes());
        } else {
            out.push(0xd2);
            out.extend_from_slice(&i.to_be_bytes());
        }
    } else {
        out.push(0xcb);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn write_value(v: &JsValue, out: &mut Vec<u8>) {
    match v {
        // msgpackr follows the convention of fixext1 type 0, data 0.
        JsValue::Undefined => out.extend_from_slice(&[0xd4, 0, 0]),
        JsValue::Null => out.push(0xc0),
        JsValue::Bool(false) => out.push(0xc2),
        JsValue::Bool(true) => out.push(0xc3),
        JsValue::Number(n) => write_number(*n, out),
        JsValue::Str(s) => write_str(s, out),
    }
}

/// msgpackr's decoder for what MetaCache stores: a flat object (a record
/// introduced by `d4 72 <id>` or a plain map) of scalars, or a scalar. Bytes
/// 0x40..=0x7f naming a record defined earlier in the same value are that
/// record; otherwise they are fixints, as in msgpackr. Nested arrays and
/// objects are refused: MetaCache never writes them.
pub fn decode_value(bytes: &[u8]) -> Result<Decoded> {
    let mut d = Decoder { buf: bytes, pos: 0, structures: vec![None; 64] };
    let v = d.read_top()?;
    if d.pos != bytes.len() {
        bail!("{} trailing bytes", bytes.len() - d.pos);
    }
    Ok(v)
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
    structures: Vec<Option<Vec<String>>>,
}

impl Decoder<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len());
        let end = end.ok_or_else(|| anyhow!("truncated at {}", self.pos))?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn be(&mut self, n: usize) -> Result<u64> {
        Ok(self.take(n)?.iter().fold(0u64, |a, &b| a << 8 | b as u64))
    }

    fn string(&mut self, n: usize) -> Result<String> {
        Ok(String::from_utf8(self.take(n)?.to_vec())?)
    }

    fn read_top(&mut self) -> Result<Decoded> {
        let b = *self.buf.get(self.pos).ok_or_else(|| anyhow!("empty value"))?;
        match b {
            0x80..=0x8f | 0xde | 0xdf | 0xd4 => {
                if b == 0xd4 && self.buf.get(self.pos + 1) != Some(&0x72) {
                    return Ok(Decoded::Scalar(self.scalar()?));
                }
                Ok(Decoded::Object(self.object()?))
            }
            0x40..=0x7f if self.structures[(b & 0x3f) as usize].is_some() => Ok(Decoded::Object(self.object()?)),
            _ => Ok(Decoded::Scalar(self.scalar()?)),
        }
    }

    fn object(&mut self) -> Result<Vec<(String, JsValue)>> {
        let b = self.take(1)?[0];
        let n = match b {
            0x80..=0x8f => (b & 0x0f) as usize,
            0xde => self.be(2)? as usize,
            0xdf => self.be(4)? as usize,
            0xd4 => {
                let ext = self.take(2)?;
                let (ty, id) = (ext[0], ext[1]);
                if ty != 0x72 || !(0x40..=0x7f).contains(&id) {
                    bail!("unsupported fixext1 type {ty:#x} data {id:#x}");
                }
                let names = self.names()?;
                self.structures[(id & 0x3f) as usize] = Some(names);
                return self.record((id & 0x3f) as usize);
            }
            0x40..=0x7f => return self.record((b & 0x3f) as usize),
            other => bail!("not an object: {other:#x}"),
        };
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let k = match self.scalar()? {
                JsValue::Str(s) => s,
                other => bail!("non-string map key {other:?}"),
            };
            out.push((k, self.scalar()?));
        }
        Ok(out)
    }

    fn names(&mut self) -> Result<Vec<String>> {
        let b = self.take(1)?[0];
        let n = match b {
            0x90..=0x9f => (b & 0x0f) as usize,
            0xdc => self.be(2)? as usize,
            0xdd => self.be(4)? as usize,
            other => bail!("record definition is not an array: {other:#x}"),
        };
        (0..n)
            .map(|_| match self.scalar()? {
                JsValue::Str(s) => Ok(s),
                other => Err(anyhow!("non-string record field {other:?}")),
            })
            .collect()
    }

    fn record(&mut self, slot: usize) -> Result<Vec<(String, JsValue)>> {
        let fields = self.structures[slot].clone().ok_or_else(|| anyhow!("record id {slot} not defined"))?;
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let v = self.scalar()?;
            out.push((f, v));
        }
        Ok(out)
    }

    fn scalar(&mut self) -> Result<JsValue> {
        let at = self.pos;
        let b = self.take(1)?[0];
        Ok(match b {
            0x00..=0x3f => JsValue::Number(b as f64),
            0x40..=0x7f => {
                if self.structures[(b & 0x3f) as usize].is_some() {
                    bail!("nested record at {at}");
                }
                JsValue::Number(b as f64)
            }
            0xa0..=0xbf => JsValue::Str(self.string((b & 0x1f) as usize)?),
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
            0xd4 => {
                let ext = self.take(2)?;
                if ext != [0, 0] {
                    bail!("unsupported fixext1 type {:#x} data {:#x} at {at}", ext[0], ext[1]);
                }
                JsValue::Undefined
            }
            0xd9 => {
                let n = self.be(1)? as usize;
                JsValue::Str(self.string(n)?)
            }
            0xda => {
                let n = self.be(2)? as usize;
                JsValue::Str(self.string(n)?)
            }
            0xdb => {
                let n = self.be(4)? as usize;
                JsValue::Str(self.string(n)?)
            }
            0xe0..=0xff => JsValue::Number(b as i8 as f64),
            other => bail!("unsupported msgpack byte {other:#x} at {at}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(n: f64) -> Vec<u8> {
        let mut out = Vec::new();
        write_number(n, &mut out);
        out
    }

    #[test]
    fn numbers_follow_msgpackr() {
        assert_eq!(num(0.0), [0x00]);
        assert_eq!(num(-0.0), [0x00]);
        assert_eq!(num(63.0), [0x3f]);
        assert_eq!(num(64.0), [0xcc, 0x40]);
        assert_eq!(num(255.0), [0xcc, 0xff]);
        assert_eq!(num(256.0), [0xcd, 0x01, 0x00]);
        assert_eq!(num(65536.0), [0xce, 0, 1, 0, 0]);
        assert_eq!(num(4294967295.0), [0xce, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(num(4294967296.0)[0], 0xcb);
        assert_eq!(num(-1.0), [0xff]);
        assert_eq!(num(-32.0), [0xe0]);
        assert_eq!(num(-33.0), [0xd0, 0xdf]);
        assert_eq!(num(-129.0), [0xd1, 0xff, 0x7f]);
        assert_eq!(num(-2147483648.0), [0xd2, 0x80, 0, 0, 0]);
        assert_eq!(num(-2147483649.0)[0], 0xcb);
        assert_eq!(num(1.5), [0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]);
        assert_eq!(num(f64::NAN)[0], 0xcb);
    }

    #[test]
    fn a_record_round_trips() {
        let fields = vec![
            ("hash".to_string(), JsValue::Str("abc".into())),
            ("mtimeMs".to_string(), JsValue::Number(1733712345678.25)),
            ("size".to_string(), JsValue::Number(64.0)),
            ("hashVersion".to_string(), JsValue::Number(1.0)),
            ("hasVectors".to_string(), JsValue::Bool(true)),
            ("generation".to_string(), JsValue::Undefined),
        ];
        let bytes = encode_record(&fields);
        assert_eq!(&bytes[..4], &[0xd4, 0x72, 0x40, 0x96]);
        assert_eq!(&bytes[bytes.len() - 3..], &[0xd4, 0, 0]);
        assert_eq!(decode_value(&bytes).unwrap(), Decoded::Object(fields));
    }

    #[test]
    fn strings_take_the_header_of_their_utf8_length() {
        let mut out = Vec::new();
        write_str(&"é".repeat(16), &mut out);
        assert_eq!(&out[..2], &[0xd9, 32]);
        out.clear();
        write_str(&"a".repeat(256), &mut out);
        assert_eq!(&out[..3], &[0xda, 1, 0]);
    }

    #[test]
    fn keys_follow_ordered_binary() {
        assert_eq!(encode_key("/a/b.ts").unwrap(), b"/a/b.ts");
        assert_eq!(encode_key("\x01x").unwrap(), b"\x1b\x04\x01x");
        let long = format!("\x01{}", "a".repeat(70));
        let mut want = vec![27u8, 1];
        want.extend_from_slice("a".repeat(70).as_bytes());
        assert_eq!(encode_key(&long).unwrap(), want);
        assert_eq!(encode_key_parts(&["marker-v1", "/repo"]).unwrap(), b"marker-v1\0/repo");
        // lmdb-js stores the empty string as the 27 prefix alone.
        assert_eq!(encode_key("").unwrap(), b"\x1b");
        assert_eq!(decode_key(b"\x1b"), Key::Str(String::new()));
        // At 64 units lmdb-js writes the key unescaped: 1 to 3 read as an
        // array, 4 is dropped. That is what an older MetaCache stored.
        let long = format!("/{}", "a".repeat(70));
        assert!(matches!(decode_key(&encode_key(&format!("{long}\x01b")).unwrap()), Key::Other(_)));
        assert_eq!(decode_key(&encode_key(&format!("{long}\x04b")).unwrap()), Key::Str(format!("{long}b")));
        assert_eq!(decode_key(&encode_key(&format!("{long}\x00b")).unwrap()), Key::Parts(vec![long.clone(), "b".into()]));
        assert_eq!(decode_key(&encode_key("/x/\x01b").unwrap()), Key::Str("/x/\x01b".into()));
        // MetaCache keys escape at any length, so every path reads back.
        for p in [format!("{long}\x01b"), format!("{long}\x04b"), format!("{long}\x00b"), format!("\x01{long}"), long.clone()] {
            assert_eq!(decode_key(&meta_key(&p).unwrap()), Key::Str(p.clone()), "{p:?}");
            assert_eq!(meta_key(&p[..10]).unwrap(), encode_key(&p[..10]).unwrap());
        }
        assert_eq!(meta_key(&long).unwrap(), encode_key(&long).unwrap());
        assert_eq!(meta_key(&format!("\x01{long}")).unwrap()[..3], [27, 4, 1]);
        assert_eq!(legacy_meta_key(&format!("{long}\x01b")), Some(encode_key(&format!("{long}\x01b")).unwrap()));
        assert_eq!(legacy_meta_key(&format!("{long}\x04\x01b")), None);
        assert_eq!(legacy_meta_key(&long), None);
        assert_eq!(legacy_meta_key("/x/\x01b"), None);
        assert!(encode_key(&"a".repeat(MAX_KEY_SIZE + 1)).is_err());
        assert_eq!(decode_key(b"/a/b.ts"), Key::Str("/a/b.ts".into()));
        assert_eq!(decode_key(b"marker-v1\0/repo"), Key::Parts(vec!["marker-v1".into(), "/repo".into()]));
    }

    /// The keys Node's watcher store wrote for 2 long project roots holding
    /// characters 0 to 4 (`lmdbKey`), read back with a binary key encoding.
    #[test]
    fn watcher_store_root_keys_are_nodes() {
        let hex = |b: &[u8]| b.iter().map(|c| format!("{c:02x}")).collect::<String>();
        let first = format!("/w/{}\x00\x01\x04x", "r".repeat(61));
        let second = format!("\x02{}", "s".repeat(63));
        assert_eq!(hex(&meta_key(&first).unwrap()), format!("2f772f{}04000401040478", "72".repeat(61)));
        assert_eq!(hex(&meta_key(&second).unwrap()), format!("1b0402{}", "73".repeat(63)));
        for root in [&first, &second] {
            assert_eq!(decode_key(&meta_key(root).unwrap()), Key::Str(root.clone()));
        }
        // The key an older gmax wrote is the unescaped bytes, except for a
        // root holding a 4 before a 0 to 4, whose bytes could be another's.
        assert_eq!(hex(&legacy_meta_key(&first).unwrap()), format!("2f772f{}00010478", "72".repeat(61)));
        assert_eq!(hex(&legacy_meta_key(&second).unwrap()), format!("1b02{}", "73".repeat(63)));
        assert_eq!(legacy_meta_key(&format!("/w/{}\x04\x01x", "r".repeat(61))), None);
    }

    #[test]
    fn the_refresh_marker_is_true() {
        assert_eq!(encode_scalar(&JsValue::Bool(true)), [0xc3]);
        assert_eq!(decode_value(&[0xc3]).unwrap(), Decoded::Scalar(JsValue::Bool(true)));
        assert_eq!(decode_value(&[0x41]).unwrap(), Decoded::Scalar(JsValue::Number(65.0)));
        assert!(decode_value(&[0xc3, 0xc3]).is_err());
    }
}
