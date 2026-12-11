//! `fts.py`'s `beforeFingerprint`: the SHA-256 of
//! `canonical([fragments, ds.list_indices(), ds.schema.serialize().hex(), canonical(ds.tags.list())])`,
//! built from the values pylance 15.0.0 hands Python, so both sides hash the
//! same bytes.
//!
//! - `canonical` is `json.dumps(value, sort_keys=True)`: `", "` and `": "`
//!   separators, keys sorted at every depth and non-ASCII escaped (`py_json`).
//!   Its `default` writes a value JSON cannot hold as `str(value)`: a
//!   segment's `fragment_ids` as `Bitmap({...})`, a tag's dates as
//!   `str(datetime)`.
//! - Fragments are `FragmentMetadata.to_json()`, not Lance's serde form.
//! - The schema is the Arrow IPC schema message pyarrow writes, built in Arrow
//!   C++'s order (`ipc_schema`). Metadata keys go in sorted order: Lance hands
//!   pyarrow a hash map, so with 2 or more keys Python's own order varies.

use anyhow::{Result, bail};
use arrow_ipc as fb;
use arrow_schema::{DataType, Field, Schema, TimeUnit};
use flatbuffers::{FlatBufferBuilder, UnionWIPOffset, WIPOffset};
use lance::Dataset;
use lance::index::DatasetIndexExt;
use lance::table::format::overlay::OverlayCoverage;
use lance::table::format::{DataFile, DeletionFileType, Fragment};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

/// The fingerprint of the dataset as `fts.py` computes it before a batch.
pub async fn before(ds: &Dataset) -> Result<String> {
    Ok(hex(&Sha256::digest(before_text(ds).await?.as_bytes())))
}

/// The text `before` hashes.
async fn before_text(ds: &Dataset) -> Result<String> {
    let fragments: Vec<Value> = ds.fragments().iter().map(fragment).collect::<Result<_>>()?;
    let mut indices = vec![];
    for d in ds.describe_indices(None).await? {
        let fields: Vec<String> = d.field_ids().iter().map(|id| ds.schema().field_path(*id as i32)).collect::<Result<_, _>>()?;
        for s in d.segments() {
            indices.push(json!({
                "name": d.name(),
                "type": d.index_type(),
                "uuid": s.uuid.to_string(),
                "fields": fields,
                "version": s.dataset_version,
                "fragment_ids": s.fragment_bitmap.as_ref().map(|b| bitmap_str(b.iter(), b.len())),
                "base_id": s.base_id,
            }));
        }
    }
    let mut tags = Map::new();
    for (name, t) in ds.tags().list().await? {
        tags.insert(
            name,
            json!({
                "branch": t.branch,
                "version": t.version,
                "created_at": t.created_at.map(py_datetime),
                "updated_at": t.updated_at.map(py_datetime),
                "manifest_size": t.manifest_size,
                "metadata": sorted(&t.metadata),
            }),
        );
    }
    let schema = hex(&ipc_schema(&Schema::from(ds.schema()))?);
    Ok(py_json(&json!([fragments, indices, schema, py_json(&Value::Object(tags))])))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sorted(map: &HashMap<String, String>) -> BTreeMap<&str, &str> {
    map.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
}

/// `json.dumps(value, sort_keys=True)` with Python's defaults.
pub fn py_json(value: &Value) -> String {
    let mut out = String::new();
    write_py(&mut out, value);
    out
}

fn write_py(out: &mut String, value: &Value) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py_str(out, key);
                out.push_str(": ");
                write_py(out, &map[key]);
            }
            out.push('}');
        }
        Value::String(s) => write_py_str(out, s),
        other => out.push_str(&other.to_string()),
    }
}

/// A string as `ensure_ascii` writes it: anything outside space to `~` is
/// escaped, as UTF-16 units.
fn write_py_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
}

/// `str()` of pylance's `Bitmap`: the first 20 ids, then the count.
fn bitmap_str(ids: impl Iterator<Item = u32>, len: u64) -> String {
    let shown: Vec<String> = ids.take(20).map(|id| id.to_string()).collect();
    if len > 20 { format!("Bitmap({{{}, ...}}, len={len})", shown.join(", ")) } else { format!("Bitmap({{{}}})", shown.join(", ")) }
}

/// `str()` of the UTC `datetime` pyo3 makes from a `DateTime<Utc>`.
fn py_datetime(t: chrono::DateTime<chrono::Utc>) -> String {
    let micros = t.timestamp_subsec_micros().min(999_999);
    let fraction = if micros == 0 { String::new() } else { format!(".{micros:06}") };
    format!("{}{fraction}+00:00", t.format("%Y-%m-%d %H:%M:%S"))
}

/// `DataFile` in `to_json`: the dataclass fields, `_path` as `path`.
fn data_file(f: &DataFile) -> Value {
    json!({
        "path": f.path,
        "fields": f.fields.as_ref(),
        "column_indices": f.column_indices.as_ref(),
        "file_major_version": f.file_major_version,
        "file_minor_version": f.file_minor_version,
        "file_size_bytes": f.file_size_bytes.get().map(|n| n.get()),
        "base_id": f.base_id,
        "file_metadata_size_bytes": f.file_metadata_size_bytes.map(|n| n.get()),
    })
}

/// `FragmentMetadata.to_json()`.
fn fragment(f: &Fragment) -> Result<Value> {
    let overlays: Vec<Value> = f
        .overlays
        .iter()
        .map(|o| {
            let offsets = match &o.coverage {
                OverlayCoverage::Shared(b) => json!(b.iter().collect::<Vec<_>>()),
                OverlayCoverage::PerField(all) => json!(all.iter().map(|b| b.iter().collect::<Vec<_>>()).collect::<Vec<_>>()),
            };
            json!({"data_file": data_file(&o.data_file), "offsets": offsets, "committed_version": o.committed_version})
        })
        .collect();
    let deletion_file = match &f.deletion_file {
        None => Value::Null,
        Some(d) => {
            if d.inline.is_some() {
                bail!("fragments: an inline deletion vector is not fingerprinted");
            }
            json!({
                "read_version": d.read_version,
                "id": d.id,
                "file_type": match d.file_type { DeletionFileType::Array => "array", DeletionFileType::Bitmap => "bitmap" },
                "num_deleted_rows": d.num_deleted_rows,
                "base_id": d.base_id,
                "path": d.path,
                "inline": null,
            })
        }
    };
    Ok(json!({
        "id": f.id,
        "files": f.files.iter().map(data_file).collect::<Vec<_>>(),
        "overlays": overlays,
        "physical_rows": f.physical_rows,
        "deletion_file": deletion_file,
        "row_id_meta": serde_json::to_value(&f.row_id_meta)?,
        "created_at_version_meta": serde_json::to_value(&f.created_at_version_meta)?,
        "last_updated_at_version_meta": serde_json::to_value(&f.last_updated_at_version_meta)?,
        "clustering_id": f.clustering_id,
        "metadata": sorted(&f.metadata),
    }))
}

/// pyarrow's `Schema.serialize()`: the continuation marker, the padded
/// length and the flatbuffer, padded to 8 bytes. Each table is built in the
/// order Arrow C++ builds it, which the bytes depend on.
pub fn ipc_schema(schema: &Schema) -> Result<Vec<u8>> {
    let mut fbb = FlatBufferBuilder::new();
    let mut fields = vec![];
    for f in schema.fields() {
        fields.push(ipc_field(&mut fbb, f)?);
    }
    let fields = fbb.create_vector(&fields);
    let metadata = key_values(&mut fbb, &schema.metadata);
    let mut s = fb::SchemaBuilder::new(&mut fbb);
    if let Some(m) = metadata {
        s.add_custom_metadata(m);
    }
    s.add_fields(fields);
    s.add_endianness(fb::Endianness::Little);
    let s = s.finish();
    let mut m = fb::MessageBuilder::new(&mut fbb);
    m.add_header(s.as_union_value());
    m.add_version(fb::MetadataVersion::V5);
    m.add_header_type(fb::MessageHeader::Schema);
    let m = m.finish();
    fbb.finish(m, None);
    let data = fbb.finished_data();
    let total = (data.len() + 8).div_ceil(8) * 8;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&u32::MAX.to_le_bytes());
    out.extend_from_slice(&i32::try_from(total - 8)?.to_le_bytes());
    out.extend_from_slice(data);
    out.resize(total, 0);
    Ok(out)
}

fn key_values<'a>(fbb: &mut FlatBufferBuilder<'a>, map: &HashMap<String, String>) -> Option<WIPOffset<flatbuffers::Vector<'a, flatbuffers::ForwardsUOffset<fb::KeyValue<'a>>>>> {
    if map.is_empty() {
        return None;
    }
    let mut pairs = vec![];
    for (k, v) in sorted(map) {
        let k = fbb.create_string(k);
        let v = fbb.create_string(v);
        let mut kv = fb::KeyValueBuilder::new(fbb);
        kv.add_value(v);
        kv.add_key(k);
        pairs.push(kv.finish());
    }
    Some(fbb.create_vector(&pairs))
}

/// One field: its type (children first), metadata, name, the children
/// vector, then the field table.
fn ipc_field<'a>(fbb: &mut FlatBufferBuilder<'a>, field: &Field) -> Result<WIPOffset<fb::Field<'a>>> {
    let mut children = vec![];
    let (kind, table): (fb::Type, WIPOffset<UnionWIPOffset>) = match field.data_type() {
        DataType::Null => (fb::Type::Null, fb::NullBuilder::new(fbb).finish().as_union_value()),
        DataType::Boolean => (fb::Type::Bool, fb::BoolBuilder::new(fbb).finish().as_union_value()),
        t @ (DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 | DataType::UInt8 | DataType::UInt16 | DataType::UInt32 | DataType::UInt64) => {
            let mut b = fb::IntBuilder::new(fbb);
            b.add_bitWidth(t.primitive_width().unwrap_or(0) as i32 * 8);
            b.add_is_signed(t.is_signed_integer());
            (fb::Type::Int, b.finish().as_union_value())
        }
        t @ (DataType::Float16 | DataType::Float32 | DataType::Float64) => {
            let mut b = fb::FloatingPointBuilder::new(fbb);
            b.add_precision(match t {
                DataType::Float16 => fb::Precision::HALF,
                DataType::Float32 => fb::Precision::SINGLE,
                _ => fb::Precision::DOUBLE,
            });
            (fb::Type::FloatingPoint, b.finish().as_union_value())
        }
        DataType::Utf8 => (fb::Type::Utf8, fb::Utf8Builder::new(fbb).finish().as_union_value()),
        DataType::LargeUtf8 => (fb::Type::LargeUtf8, fb::LargeUtf8Builder::new(fbb).finish().as_union_value()),
        DataType::Binary => (fb::Type::Binary, fb::BinaryBuilder::new(fbb).finish().as_union_value()),
        DataType::LargeBinary => (fb::Type::LargeBinary, fb::LargeBinaryBuilder::new(fbb).finish().as_union_value()),
        DataType::FixedSizeBinary(width) => {
            let mut b = fb::FixedSizeBinaryBuilder::new(fbb);
            b.add_byteWidth(*width);
            (fb::Type::FixedSizeBinary, b.finish().as_union_value())
        }
        DataType::List(child) => {
            children.push(ipc_field(fbb, child)?);
            (fb::Type::List, fb::ListBuilder::new(fbb).finish().as_union_value())
        }
        DataType::LargeList(child) => {
            children.push(ipc_field(fbb, child)?);
            (fb::Type::LargeList, fb::LargeListBuilder::new(fbb).finish().as_union_value())
        }
        DataType::FixedSizeList(child, size) => {
            children.push(ipc_field(fbb, child)?);
            let mut b = fb::FixedSizeListBuilder::new(fbb);
            b.add_listSize(*size);
            (fb::Type::FixedSizeList, b.finish().as_union_value())
        }
        DataType::Struct(fields) => {
            for child in fields {
                children.push(ipc_field(fbb, child)?);
            }
            (fb::Type::Struct_, fb::Struct_Builder::new(fbb).finish().as_union_value())
        }
        DataType::Date32 | DataType::Date64 => {
            let mut b = fb::DateBuilder::new(fbb);
            b.add_unit(if *field.data_type() == DataType::Date32 { fb::DateUnit::DAY } else { fb::DateUnit::MILLISECOND });
            (fb::Type::Date, b.finish().as_union_value())
        }
        DataType::Timestamp(unit, zone) => {
            let zone = zone.as_deref().filter(|z| !z.is_empty()).map(|z| fbb.create_string(z));
            let mut b = fb::TimestampBuilder::new(fbb);
            if let Some(z) = zone {
                b.add_timezone(z);
            }
            b.add_unit(match unit {
                TimeUnit::Second => fb::TimeUnit::SECOND,
                TimeUnit::Millisecond => fb::TimeUnit::MILLISECOND,
                TimeUnit::Microsecond => fb::TimeUnit::MICROSECOND,
                TimeUnit::Nanosecond => fb::TimeUnit::NANOSECOND,
            });
            (fb::Type::Timestamp, b.finish().as_union_value())
        }
        other => bail!("schema: a {other} column is not fingerprinted"),
    };
    let metadata = key_values(fbb, field.metadata());
    let name = fbb.create_string(field.name());
    let children = fbb.create_vector(&children);
    let mut b = fb::FieldBuilder::new(fbb);
    if let Some(m) = metadata {
        b.add_custom_metadata(m);
    }
    b.add_children(children);
    b.add_type_(table);
    b.add_name(name);
    b.add_type_type(kind);
    b.add_nullable(field.is_nullable());
    Ok(b.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_schema::Fields;
    use std::sync::Arc;

    /// pyarrow 26.0.1's `serialize()` of the same schema: every type this
    /// module writes, names of 1 to 9 letters, nested children, and field and
    /// schema metadata.
    #[test]
    fn schema_bytes_match_pyarrow() {
        let item = |t: DataType| Arc::new(Field::new("item", t, true));
        let md = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<HashMap<_, _>>();
        let fields = vec![
            Field::new("a", DataType::Utf8, false),
            Field::new("i", DataType::Int32, true).with_metadata(md(&[("k1", "v1"), ("k2", "v2")])),
            Field::new("vector", DataType::FixedSizeList(item(DataType::Float32), 4), false),
            Field::new("abcdefghi", DataType::Boolean, true),
            Field::new("f", DataType::Float32, true),
            Field::new("bin", DataType::Binary, true),
            Field::new("d", DataType::Float64, true),
            Field::new("li", DataType::List(item(DataType::Int32)), true),
            Field::new("ls", DataType::List(item(DataType::Utf8)), true),
            Field::new("ll", DataType::LargeList(item(DataType::Int64)), true),
            Field::new("lu", DataType::LargeUtf8, true),
            Field::new("lb", DataType::LargeBinary, true),
            Field::new("fsb", DataType::FixedSizeBinary(3), true),
            Field::new("u8", DataType::UInt8, true),
            Field::new("h", DataType::Float16, true),
            Field::new("st", DataType::Struct(Fields::from(vec![Field::new("x", DataType::Int16, true), Field::new("yy", DataType::Utf8, false)])), true),
            Field::new("d32", DataType::Date32, true),
            Field::new("d64", DataType::Date64, true),
            Field::new("ts", DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())), true),
            Field::new("tsn", DataType::Timestamp(TimeUnit::Nanosecond, None), true),
            Field::new("n", DataType::Null, true),
        ];
        let schema = Schema::new_with_metadata(fields, md(&[("a", "1")]));
        let expected = concat!(
            "ffffffffa80500001000000000000a000e000600050008000a000000000104001000000000000a000c00000004000800",
            "0a0000002c00000004000000010000000400000008fbffff100000000400000001000000310000000100000061000000",
            "150000002005000088040000fc030000cc0300009c0300007403000048030000ec020000980200003c02000014020000",
            "ec010000c0010000940100006c010000ec000000c000000098000000580000002c0000000400000018fcffff00000101",
            "10000000140000000400000000000000010000006e00000034fbffff3cfcffff0000010a100000001400000004000000",
            "000000000300000074736e00cefcffff0000030064fcffff0000010a100000001c000000040000000000000002000000",
            "7473000008000c00060008000800000000000200040000000300000055544300a0fcffff000001081000000014000000",
            "04000000000000000300000064363400bcfbffffc4fcffff000001081000000014000000040000000000000003000000",
            "6433320056fdffff00000000ecfcffff0000010d180000001c0000000400000002000000380000001000000002000000",
            "7374000010fcffff44fcffff0000000510000000140000000400000000000000020000007979000034fcffff3cfdffff",
            "000001021000000014000000040000000000000001000000780000009cfcffff000000011000000068fdffff00000103",
            "10000000140000000400000000000000010000006800000084fcffff8cfdffff00000102100000001400000004000000",
            "000000000200000075380000bafdffff08000000b4fdffff0000010f1000000014000000040000000000000003000000",
            "66736200e2fdffff03000000dcfdffff0000011310000000140000000400000000000000020000006c620000f8fcffff",
            "00feffff0000011410000000140000000400000000000000020000006c7500001cfdffff24feffff0000011514000000",
            "18000000040000000100000010000000020000006c6c000044fdffff4cfeffff00000102100000001800000004000000",
            "00000000040000006974656d00000000b0fdffff00000001400000007cfeffff0000010c140000001800000004000000",
            "0100000010000000020000006c7300009cfdffffa4feffff000001051000000018000000040000000000000004000000",
            "6974656d00000000c4fdffffccfeffff0000010c1400000018000000040000000100000010000000020000006c690000",
            "ecfdfffff4feffff0000010210000000180000000400000000000000040000006974656d0000000058feffff00000001",
            "2000000024ffffff00000103100000001400000004000000000000000100000064000000b6ffffff000002004cffffff",
            "00000104100000001400000004000000000000000300000062696e0068feffff70ffffff000001031000000018000000",
            "040000000000000001000000660006000800060006000000000001009cffffff00000106100000001c00000004000000",
            "0000000009000000616263646566676869000000c0fefffff4feffff0000001014000000240000000400000001000000",
            "3000000006000000766563746f72000000000600080004000600000004000000100014000800060007000c0000001000",
            "1000000000000103100000001c0000000400000000000000040000006974656d00000600060004000600000001001200",
            "18000800060007000c000000100014001200000000000102140000006c00000008000000100000000000000001000000",
            "69000000020000002c00000004000000e4ffffff10000000040000000200000076320000020000006b32000008000c00",
            "040008000800000010000000040000000200000076310000020000006b31000008000c00080007000800000000000001",
            "20000000100014000800000007000c000000100010000000000000051000000018000000040000000000000001000000",
            "61000000040004000400000000000000",
        );
        assert_eq!(hex(&ipc_schema(&schema).unwrap()), expected);
    }

    #[test]
    fn json_is_python_dumps_with_sorted_keys() {
        let value = json!({
            "b": "\u{e9}\u{2028}\u{1F600}\u{7f}\"\\\n\t\r\u{8}\u{c}\u{1}/~ ",
            "a": [1, null, true, false, {}, [], u64::MAX],
            "B": {"z": 1, "y": "x"},
        });
        assert_eq!(
            py_json(&value),
            r#"{"B": {"y": "x", "z": 1}, "a": [1, null, true, false, {}, [], 18446744073709551615], "b": "\u00e9\u2028\ud83d\ude00\u007f\"\\\n\t\r\b\f\u0001/~ "}"#
        );
    }

    #[test]
    fn bitmaps_and_dates_print_as_python_str_does() {
        assert_eq!(bitmap_str(std::iter::empty(), 0), "Bitmap({})");
        assert_eq!(bitmap_str(0..20, 20), format!("Bitmap({{{}}})", (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")));
        assert_eq!(bitmap_str(0..21, 21), format!("Bitmap({{{}, ...}}, len=21)", (0..20).map(|i| i.to_string()).collect::<Vec<_>>().join(", ")));
        let at = |s: &str| chrono::DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&chrono::Utc);
        assert_eq!(py_datetime(at("2026-12-11T20:36:51.922764999Z")), "2026-12-11 20:36:51.922764+00:00");
        assert_eq!(py_datetime(at("2026-01-02T03:04:05Z")), "2026-01-02 03:04:05+00:00");
    }
}
