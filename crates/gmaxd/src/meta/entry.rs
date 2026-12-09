//! `MetaEntry` (`src/lib/store/meta-cache.ts`) as the JS object it is: fields
//! in insertion order, each present with a value, present as `undefined`, or
//! absent. msgpackr writes the fields in that order, so a re-encoded entry is
//! byte-equal to Node's only if the order and the undefined fields are kept.
//! Setting a field works as JS assignment and object spread do: an existing
//! field keeps its place, a new one goes last.

use super::codec::JsValue;

pub const HASH: &str = "hash";
pub const MTIME_MS: &str = "mtimeMs";
pub const SIZE: &str = "size";
pub const HASH_VERSION: &str = "hashVersion";
pub const HAS_VECTORS: &str = "hasVectors";
pub const DOC_STATUS_REFRESH: &str = "docStatusRefresh";
pub const GENERATION: &str = "generation";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetaEntry {
    fields: Vec<(String, JsValue)>,
}

impl MetaEntry {
    /// The entry the batch processor writes for a file it indexed
    /// (`batch-processor.ts`, `syncer.ts`): hash, mtimeMs, size, hashVersion,
    /// hasVectors, then generation. `watcher-batch.ts` leaves `generation`
    /// out when it has no mark; pass `None` for that.
    pub fn indexed(
        hash: &str,
        mtime_ms: f64,
        size: f64,
        hash_version: f64,
        has_vectors: bool,
        generation: Option<&str>,
    ) -> Self {
        let mut e = Self::default();
        e.set(HASH, JsValue::Str(hash.into()));
        e.set(MTIME_MS, JsValue::Number(mtime_ms));
        e.set(SIZE, JsValue::Number(size));
        e.set(HASH_VERSION, JsValue::Number(hash_version));
        e.set(HAS_VECTORS, JsValue::Bool(has_vectors));
        if let Some(g) = generation {
            e.set(GENERATION, JsValue::Str(g.into()));
        }
        e
    }

    pub fn from_fields(fields: Vec<(String, JsValue)>) -> Self {
        Self { fields }
    }

    pub fn fields(&self) -> &[(String, JsValue)] {
        &self.fields
    }

    /// `entry[name]`: `None` when the field is absent; `Some(Undefined)` when
    /// it is present as undefined.
    pub fn get(&self, name: &str) -> Option<&JsValue> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// `entry[name] = value`.
    pub fn set(&mut self, name: &str, value: JsValue) {
        match self.fields.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = value,
            None => self.fields.push((name.to_string(), value)),
        }
    }

    /// `{ ...entry, [name]: value }`.
    pub fn with(&self, name: &str, value: JsValue) -> Self {
        let mut e = self.clone();
        e.set(name, value);
        e
    }

    fn str_field(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(JsValue::Str(s)) => Some(s),
            _ => None,
        }
    }

    fn num_field(&self, name: &str) -> Option<f64> {
        match self.get(name) {
            Some(JsValue::Number(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn hash(&self) -> Option<&str> {
        self.str_field(HASH)
    }
    pub fn mtime_ms(&self) -> Option<f64> {
        self.num_field(MTIME_MS)
    }
    pub fn size(&self) -> Option<f64> {
        self.num_field(SIZE)
    }
    pub fn hash_version(&self) -> Option<f64> {
        self.num_field(HASH_VERSION)
    }
    /// Set only when the field is a boolean (`typeof === "boolean"`).
    pub fn has_vectors(&self) -> Option<bool> {
        match self.get(HAS_VECTORS) {
            Some(JsValue::Bool(b)) => Some(*b),
            _ => None,
        }
    }
    pub fn doc_status_refresh(&self) -> Option<&str> {
        self.str_field(DOC_STATUS_REFRESH)
    }
    pub fn generation(&self) -> Option<&str> {
        self.str_field(GENERATION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_keeps_places_and_appends_new_fields() {
        let e = MetaEntry::indexed("h", 1.5, 10.0, 1.0, true, None);
        let names = |e: &MetaEntry| e.fields().iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
        let moved = e.with(MTIME_MS, JsValue::Number(2.5));
        assert_eq!(names(&moved), names(&e));
        assert_eq!(moved.mtime_ms(), Some(2.5));
        let refreshed = e.with(DOC_STATUS_REFRESH, JsValue::Str("pending".into()));
        assert_eq!(names(&refreshed).last().unwrap(), DOC_STATUS_REFRESH);
        let again = refreshed.with(DOC_STATUS_REFRESH, JsValue::Str("indexed".into())).with(GENERATION, JsValue::Undefined);
        assert_eq!(names(&again)[5], DOC_STATUS_REFRESH);
        assert_eq!(again.get(GENERATION), Some(&JsValue::Undefined));
        assert_eq!(again.generation(), None);
    }
}
