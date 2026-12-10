//! A JavaScript object as Node's config code handles it: keys that hold
//! `undefined` (dropped by `JSON.stringify`, but still overriding in a
//! spread), integer-like keys enumerated first, `{...v}` of any JSON value,
//! and `JSON.stringify(v, null, 2)` with JavaScript's number text.

use crate::cli::out::js_number;
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Obj(Vec<(String, Option<Value>)>);

/// A canonical array index (`"0"`, `"12"`, below 2^32 - 1), which JavaScript
/// enumerates before every other key, in ascending order.
fn array_index(k: &str) -> Option<u64> {
    if k.is_empty() || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse::<u64>().ok().filter(|n| *n < u32::MAX as u64)
}

impl Obj {
    pub fn new() -> Obj {
        Obj(vec![])
    }

    /// `{...v}`: an object's entries, an array's or a string's index keys,
    /// nothing for anything else.
    pub fn spread_of(v: &Value) -> Obj {
        let mut o = Obj::new();
        match v {
            Value::Object(m) => m.iter().for_each(|(k, v)| o.set(k, Some(v.clone()))),
            Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| o.set(&i.to_string(), Some(v.clone()))),
            Value::String(s) => s.encode_utf16().enumerate().for_each(|(i, u)| {
                o.set(&i.to_string(), Some(Value::String(String::from_utf16_lossy(&[u]))));
            }),
            _ => {}
        }
        o
    }

    /// `o[k]`, `None` for absent or `undefined`.
    pub fn get(&self, k: &str) -> Option<&Value> {
        self.0.iter().find(|(key, _)| key == k).and_then(|(_, v)| v.as_ref())
    }

    /// `k in o`.
    #[cfg(test)]
    pub fn has(&self, k: &str) -> bool {
        self.0.iter().any(|(key, _)| key == k)
    }

    /// `o[k] = v` (`None` is `undefined`): an existing key keeps its place.
    pub fn set(&mut self, k: &str, v: Option<Value>) {
        match self.0.iter_mut().find(|(key, _)| key == k) {
            Some(slot) => slot.1 = v,
            None => self.0.push((k.to_string(), v)),
        }
    }

    /// `delete o[k]`.
    pub fn delete(&mut self, k: &str) {
        self.0.retain(|(key, _)| key != k);
    }

    /// The keys in JavaScript's enumeration order.
    fn ordered(&self) -> Vec<&(String, Option<Value>)> {
        let mut indexed: Vec<(u64, &(String, Option<Value>))> =
            self.0.iter().filter_map(|e| array_index(&e.0).map(|n| (n, e))).collect();
        indexed.sort_by_key(|(n, _)| *n);
        indexed.into_iter().map(|(_, e)| e).chain(self.0.iter().filter(|e| array_index(&e.0).is_none())).collect()
    }

    /// `{...self, ...other}`.
    pub fn spread(&self, other: &Obj) -> Obj {
        let mut out = Obj::new();
        for (k, v) in self.ordered().into_iter().chain(other.ordered()) {
            out.set(k, v.clone());
        }
        out
    }

    /// `Object.assign(self, other)`.
    pub fn assign(&mut self, other: &Obj) {
        for (k, v) in other.ordered() {
            self.set(k, v.clone());
        }
    }

    /// The object `JSON.stringify` sees: `undefined` keys dropped.
    pub fn to_map(&self) -> Map<String, Value> {
        self.ordered().into_iter().filter_map(|(k, v)| v.clone().map(|v| (k.clone(), v))).collect()
    }
}

/// Numbers as JavaScript prints them, so serde's printer writes `1`, not `1.0`.
fn js_numbers(v: &mut Value) {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                let text = js_number(f);
                if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                    *v = parsed;
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(js_numbers),
        Value::Object(m) => m.values_mut().for_each(js_numbers),
        _ => {}
    }
}

/// `JSON.stringify(v, null, 2)`.
pub fn js_pretty(v: &Value) -> String {
    let mut v = v.clone();
    js_numbers(&mut v);
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// `JSON.parse(text)` with JavaScript's key order (array indices first).
pub fn js_parse(text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(text).ok()?;
    Some(reorder(v))
}

fn reorder(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut o = Obj::new();
            for (k, v) in m {
                o.set(&k, Some(reorder(v)));
            }
            Value::Object(o.to_map())
        }
        Value::Array(a) => Value::Array(a.into_iter().map(reorder).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spreads_keep_javascript_order_and_undefined() {
        let base = Obj::spread_of(&json!({"b": 1, "2": "x", "a": 2}));
        let mut over = Obj::new();
        over.set("a", None);
        over.set("c", Some(json!(3)));
        over.set("1", Some(json!(true)));
        let merged = base.spread(&over);
        assert_eq!(js_pretty(&Value::Object(merged.to_map())), "{\n  \"1\": true,\n  \"2\": \"x\",\n  \"b\": 1,\n  \"c\": 3\n}");
        assert!(merged.has("a"));
        assert_eq!(merged.get("a"), None);
    }

    #[test]
    fn spread_of_arrays_and_strings_gives_index_keys() {
        assert_eq!(Obj::spread_of(&json!([5, 6])).to_map(), json!({"0": 5, "1": 6}).as_object().unwrap().clone());
        assert_eq!(Obj::spread_of(&json!("ab")).to_map(), json!({"0": "a", "1": "b"}).as_object().unwrap().clone());
        assert_eq!(Obj::spread_of(&json!(3)).to_map(), Map::new());
    }

    #[test]
    fn numbers_print_as_json_stringify_does() {
        assert_eq!(js_pretty(&json!({"n": 1.0, "f": 0.5, "e": []})), "{\n  \"n\": 1,\n  \"f\": 0.5,\n  \"e\": []\n}");
        assert_eq!(js_parse("{\"z\":1,\"10\":2,\"01\":3}").unwrap().to_string(), "{\"10\":2,\"z\":1,\"01\":3}");
    }
}
