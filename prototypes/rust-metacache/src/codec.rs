//! Decoders for what lmdb-js stores: ordered-binary keys, its LZ4 value
//! compression, and msgpackr values with the record extension.

use anyhow::{Result, anyhow, bail};

/// A decoded msgpackr value. Numbers keep their wire type so a report can say
/// how each was encoded; comparisons use `as_f64` because JS has one number.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(i64),
    UInt(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Bin(Vec<u8>),
    Array(Vec<Value>),
    /// A msgpack map or a msgpackr record; field order is wire order.
    Map(Vec<(String, Value)>),
}

impl Value {
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Int(i) => Some(i as f64),
            Value::UInt(u) => Some(u as f64),
            Value::F32(f) => Some(f as f64),
            Value::F64(f) => Some(f),
            _ => None,
        }
    }

    pub fn wire_type(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::UInt(_) => "uint",
            Value::F32(_) => "float32",
            Value::F64(_) => "float64",
            Value::Str(_) => "str",
            Value::Bin(_) => "bin",
            Value::Array(_) => "array",
            Value::Map(_) => "map",
        }
    }
}

/// A key as ordered-binary encodes it: a string, or an array of parts joined
/// by a 0 byte. Other key types (numbers, booleans, symbols) are not used by
/// MetaCache and come back as `Other` with the raw bytes.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Str(String),
    Parts(Vec<String>),
    Other(Vec<u8>),
}

pub fn decode_key(bytes: &[u8]) -> Key {
    // Split on 0 separators, skipping the byte after a 4 escape.
    let mut parts = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < bytes.len() {
        match bytes[i] {
            4 => i += 2,
            0 => {
                parts.push(&bytes[start..i]);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    parts.push(&bytes[start.min(bytes.len())..]);
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        match decode_key_string(part) {
            Some(s) => out.push(s),
            None => return Key::Other(bytes.to_vec()),
        }
    }
    if out.len() == 1 {
        Key::Str(out.pop().unwrap())
    } else {
        Key::Parts(out)
    }
}

/// ordered-binary writes a string as UTF-8, prefixed with 27 when its first
/// character is below 28, and escapes characters 0..=4 as `4, c`.
fn decode_key_string(part: &[u8]) -> Option<String> {
    let body = match part.first() {
        Some(27) => &part[1..],
        Some(&c) if c >= 28 => part,
        _ => return None,
    };
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i] == 4 && i + 1 < body.len() {
            out.push(body[i + 1]);
            i += 2;
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// lmdb-js `compression: true`: a value of 1000 bytes or more, or one whose
/// first byte is 250 or above, is stored as LZ4 block data against the
/// package's dictionary (dict/dict.txt, trimmed to a multiple of 8 bytes),
/// behind a header of 254 + 24-bit length or 255 + 0 + 48-bit length.
pub fn decompress(stored: &[u8], dict: &[u8]) -> Result<Option<Vec<u8>>> {
    let (len, header) = match stored.first() {
        Some(254) if stored.len() >= 4 => (
            (stored[1] as usize) << 16 | (stored[2] as usize) << 8 | stored[3] as usize,
            4,
        ),
        Some(255) if stored.len() >= 8 => (
            stored[2..8].iter().fold(0usize, |n, &b| n << 8 | b as usize),
            8,
        ),
        _ => return Ok(None),
    };
    let dict = &dict[..dict.len() & !7];
    let out = lz4_flex::block::decompress_with_dict(&stored[header..], len, dict)
        .map_err(|e| anyhow!("lz4: {e}"))?;
    Ok(Some(out))
}

/// msgpackr's decoder with `useRecords` on and no shared structures, which is
/// what lmdb-js gives MetaCache: a record is introduced by fixext1 type 0x72
/// (`d4 72 <id>`, id in 0x40..=0x7f), then an array of field names, then the
/// field values. Later bytes 0x40..=0x7f that name a defined id are records
/// with that structure; undefined ids are plain fixints, as in msgpackr.
/// Definitions live for one value only.
pub fn decode_value(bytes: &[u8]) -> Result<Value> {
    let mut d = Decoder { buf: bytes, pos: 0, structures: vec![None; 64] };
    let v = d.read()?;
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

    fn str(&mut self, n: usize) -> Result<Value> {
        Ok(Value::Str(String::from_utf8(self.take(n)?.to_vec())?))
    }

    fn array(&mut self, n: usize) -> Result<Value> {
        (0..n).map(|_| self.read()).collect::<Result<_>>().map(Value::Array)
    }

    fn map(&mut self, n: usize) -> Result<Value> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let k = match self.read()? {
                Value::Str(s) => s,
                other => bail!("non-string map key {other:?}"),
            };
            out.push((k, self.read()?));
        }
        Ok(Value::Map(out))
    }

    fn record(&mut self, slot: usize) -> Result<Value> {
        let fields = self.structures[slot].clone().unwrap();
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let v = self.read()?;
            out.push((f, v));
        }
        Ok(Value::Map(out))
    }

    fn read(&mut self) -> Result<Value> {
        let b = self.take(1)?[0];
        Ok(match b {
            0x00..=0x3f => Value::Int(b as i64),
            0x40..=0x7f => {
                let slot = (b & 0x3f) as usize;
                if self.structures[slot].is_some() {
                    return self.record(slot);
                }
                Value::Int(b as i64)
            }
            0x80..=0x8f => return self.map((b & 0x0f) as usize),
            0x90..=0x9f => return self.array((b & 0x0f) as usize),
            0xa0..=0xbf => return self.str((b & 0x1f) as usize),
            0xc0 => Value::Nil,
            0xc2 => Value::Bool(false),
            0xc3 => Value::Bool(true),
            0xc4 => {
                let n = self.be(1)? as usize;
                Value::Bin(self.take(n)?.to_vec())
            }
            0xc5 => {
                let n = self.be(2)? as usize;
                Value::Bin(self.take(n)?.to_vec())
            }
            0xc6 => {
                let n = self.be(4)? as usize;
                Value::Bin(self.take(n)?.to_vec())
            }
            0xca => Value::F32(f32::from_bits(self.be(4)? as u32)),
            0xcb => Value::F64(f64::from_bits(self.be(8)?)),
            0xcc => Value::UInt(self.be(1)?),
            0xcd => Value::UInt(self.be(2)?),
            0xce => Value::UInt(self.be(4)?),
            0xcf => Value::UInt(self.be(8)?),
            0xd0 => Value::Int(self.be(1)? as u8 as i8 as i64),
            0xd1 => Value::Int(self.be(2)? as u16 as i16 as i64),
            0xd2 => Value::Int(self.be(4)? as u32 as i32 as i64),
            0xd3 => Value::Int(self.be(8)? as i64),
            0xd4 => {
                let ext = self.take(2)?;
                let (ty, id) = (ext[0], ext[1]);
                if ty != 0x72 || !(0x40..=0x7f).contains(&id) {
                    bail!("unsupported fixext1 type {ty:#x} data {id:#x}");
                }
                let names = match self.read()? {
                    Value::Array(a) => a
                        .into_iter()
                        .map(|v| match v {
                            Value::Str(s) => Ok(s),
                            other => Err(anyhow!("non-string record field {other:?}")),
                        })
                        .collect::<Result<Vec<_>>>()?,
                    other => bail!("record definition is not an array: {other:?}"),
                };
                let slot = (id & 0x3f) as usize;
                self.structures[slot] = Some(names);
                return self.record(slot);
            }
            0xd9 => {
                let n = self.be(1)? as usize;
                return self.str(n);
            }
            0xda => {
                let n = self.be(2)? as usize;
                return self.str(n);
            }
            0xdb => {
                let n = self.be(4)? as usize;
                return self.str(n);
            }
            0xdc => {
                let n = self.be(2)? as usize;
                return self.array(n);
            }
            0xdd => {
                let n = self.be(4)? as usize;
                return self.array(n);
            }
            0xde => {
                let n = self.be(2)? as usize;
                return self.map(n);
            }
            0xdf => {
                let n = self.be(4)? as usize;
                return self.map(n);
            }
            0xe0..=0xff => Value::Int(b as i8 as i64),
            other => bail!("unsupported msgpack byte {other:#x} at {}", self.pos - 1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bytes written by hand in the layout msgpackr produces for a flat object.
    fn record(fields: &[&str], values: &[u8]) -> Vec<u8> {
        let mut b = vec![0xd4, 0x72, 0x40, 0x90 | fields.len() as u8];
        for f in fields {
            b.push(0xa0 | f.len() as u8);
            b.extend_from_slice(f.as_bytes());
        }
        b.extend_from_slice(values);
        b
    }

    #[test]
    fn decodes_a_record_with_float_and_uint8_fields() {
        let mut values = vec![0xa3, b'a', b'b', b'c', 0xcb];
        values.extend_from_slice(&1.5f64.to_bits().to_be_bytes());
        values.extend_from_slice(&[0xcc, 0x40, 0x01, 0xc3]);
        let v = decode_value(&record(&["hash", "mtimeMs", "size", "hashVersion", "hasVectors"], &values))
            .unwrap();
        assert_eq!(
            v,
            Value::Map(vec![
                ("hash".into(), Value::Str("abc".into())),
                ("mtimeMs".into(), Value::F64(1.5)),
                ("size".into(), Value::UInt(64)),
                ("hashVersion".into(), Value::Int(1)),
                ("hasVectors".into(), Value::Bool(true)),
            ])
        );
    }

    #[test]
    fn an_undefined_record_id_is_a_fixint() {
        assert_eq!(decode_value(&[0x41]).unwrap(), Value::Int(0x41));
        assert_eq!(decode_value(&[0xc3]).unwrap(), Value::Bool(true));
    }

    #[test]
    fn decodes_string_and_array_keys() {
        assert_eq!(decode_key(b"/a/b.ts"), Key::Str("/a/b.ts".into()));
        assert_eq!(
            decode_key(b"marker-v1\0/repo"),
            Key::Parts(vec!["marker-v1".into(), "/repo".into()])
        );
        assert_eq!(decode_key(b"\x1b\x04\x01x"), Key::Str("\x01x".into()));
        assert_eq!(decode_key(b"\x1b\x04\x00x"), Key::Str("\x00x".into()));
        assert!(matches!(decode_key(&[7]), Key::Other(_)));
    }

    #[test]
    fn rejects_trailing_bytes() {
        assert!(decode_value(&[0xc3, 0xc3]).is_err());
    }
}
