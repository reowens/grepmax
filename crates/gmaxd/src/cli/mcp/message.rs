//! The stdio transport's `deserializeMessage`
//! (`core-internal/src/shared/stdio.ts`): `JSON.parse`, then
//! `JSONRPCMessageSchema.parse`, the schema from `@modelcontextprotocol/core`
//! 2.4.0 (`src/schemas.ts`) as zod 4.6.7 runs it (`v4/core/schemas.js`:
//! `$ZodObject` and `handleCatchall`, `$ZodUnion`'s `handleUnionResults`,
//! `$ZodNumber`, `$ZodCheckNumberFormat`; messages from `v4/locales/en.js`).
//! A message that fails is dropped and its `ZodError` message,
//! `JSON.stringify(issues, null, 2)`, goes to `onerror`.

use super::rpc::type_issue;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

const MAX_SAFE: f64 = 9007199254740991.0;
const RELATED_TASK: &str = "io.modelcontextprotocol/related-task";

/// A zod issue as raised, before `util.finalizeIssue`: its own fields, its
/// path from where it was raised, and `continue` (`util.aborted` reads a
/// result whose issues all continue as not aborted).
struct Issue {
    fields: Value,
    path: Vec<Value>,
    message: String,
    continues: bool,
}

impl Issue {
    fn new(fields: Value, message: impl Into<String>, continues: bool) -> Issue {
        Issue { fields, path: vec![], message: message.into(), continues }
    }

    /// `finalizeIssue`: the fields, then `path`, then `message`.
    fn finalize(&self) -> Value {
        let mut out = self.fields.as_object().cloned().unwrap_or_default();
        out.insert("path".into(), Value::Array(self.path.clone()));
        out.insert("message".into(), Value::String(self.message.clone()));
        Value::Object(out)
    }
}

type Check = fn(Option<&Value>) -> Vec<Issue>;

/// `JSON.parse(line)`: serde's parse, except that a number past f64's range,
/// which `JSON.parse` reads as `Infinity`, stands as an infinity marker
/// (`infinity`) where serde refuses the whole line.
pub fn parse(text: &str) -> Option<Value> {
    match serde_json::from_str(text) {
        Ok(v) => Some(v),
        Err(e) if e.to_string().starts_with("number out of range") => serde_json::from_str(&mark_infinities(text)?).ok(),
        Err(_) => None,
    }
}

/// The text with every infinite number token, in JSON's number grammar, as
/// a marker string; `None` when there is none.
fn mark_infinities(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut i, mut from, mut found) = (0, 0, false);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && matches!(bytes[i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
                    i += 1;
                }
                let token = &text[start..i];
                if let Some(f) = json_number(token).filter(|f| f.is_infinite()) {
                    out.push_str(&text[from..start]);
                    out.push_str(&Value::String(infinity(f > 0.0)).to_string());
                    from = i;
                    found = true;
                }
            }
            _ => i += 1,
        }
    }
    found.then(|| out + &text[from..])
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

/// The marker for `Infinity` or `-Infinity`: a string no client can name,
/// as it carries a key drawn at startup.
fn infinity(positive: bool) -> String {
    format!("{}{}", marker(), if positive { "+" } else { "-" })
}

fn marker() -> &'static str {
    use std::hash::{BuildHasher, Hasher};
    static MARKER: OnceLock<String> = OnceLock::new();
    MARKER.get_or_init(|| format!("\u{fdd0}{:016x}", std::collections::hash_map::RandomState::new().build_hasher().finish()))
}

/// The number a value holds as `JSON.parse` gives it.
fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => match s.strip_prefix(marker())? {
            "+" => Some(f64::INFINITY),
            "-" => Some(f64::NEG_INFINITY),
            _ => None,
        },
        _ => None,
    }
}

/// An `invalid_type` issue; zod names a non-finite number by its value
/// (`getTypeName`), and `$ZodNumber` adds it as `received`.
fn invalid_type(expected: &str, v: Option<&Value>) -> Issue {
    if let Some(f) = number(v).filter(|f| f.is_infinite()) {
        let name = if f > 0.0 { "Infinity" } else { "-Infinity" };
        let mut fields = json!({"expected": expected, "code": "invalid_type"});
        if expected == "number" {
            fields["received"] = json!(name);
        }
        return Issue::new(fields, format!("Invalid input: expected {expected}, received {name}"), false);
    }
    let mut fields = type_issue(expected, &[], v);
    let message = fields["message"].as_str().unwrap_or_default().to_string();
    if let Some(o) = fields.as_object_mut() {
        o.shift_remove("path");
        o.shift_remove("message");
    }
    Issue::new(fields, message, false)
}

fn string(v: Option<&Value>) -> Vec<Issue> {
    match v {
        Some(Value::String(_)) if number(v).is_none() => vec![],
        _ => vec![invalid_type("string", v)],
    }
}

/// `z.literal(JSONRPC_VERSION)`.
fn jsonrpc(v: Option<&Value>) -> Vec<Issue> {
    if v.and_then(Value::as_str) == Some("2.0") && number(v).is_none() {
        return vec![];
    }
    vec![Issue::new(json!({"code": "invalid_value", "values": ["2.0"]}), "Invalid input: expected \"2.0\"", false)]
}

/// `z.number().int()`: `$ZodNumber`, then the `safeint` format check, whose
/// range issues continue.
fn int(v: Option<&Value>) -> Vec<Issue> {
    let Some(f) = number(v).filter(|f| f.is_finite()) else { return vec![invalid_type("number", v)] };
    if f.fract() != 0.0 {
        let fields = json!({"expected": "int", "format": "safeint", "code": "invalid_type"});
        return vec![Issue::new(fields, "Invalid input: expected int, received number", false)];
    }
    let note = "Integers must be within the safe integer range.";
    if f > MAX_SAFE {
        let fields = json!({"code": "too_big", "maximum": 9007199254740991_i64, "note": note, "origin": "int", "inclusive": true});
        return vec![Issue::new(fields, "Too big: expected int to be <=9007199254740991", true)];
    }
    if f < -MAX_SAFE {
        let fields = json!({"code": "too_small", "minimum": -9007199254740991_i64, "note": note, "origin": "int", "inclusive": true});
        return vec![Issue::new(fields, "Too small: expected int to be >=-9007199254740991", true)];
    }
    vec![]
}

fn any(_: Option<&Value>) -> Vec<Issue> {
    vec![]
}

/// `handleUnionResults`: valid when an option is; otherwise the one option
/// that did not abort, or every option's issues as one `invalid_union`.
fn union(v: Option<&Value>, options: &[Check]) -> Vec<Issue> {
    let results: Vec<Vec<Issue>> = options.iter().map(|check| check(v)).collect();
    if results.iter().any(Vec::is_empty) {
        return vec![];
    }
    let live = |r: &Vec<Issue>| r.iter().all(|i| i.continues);
    if results.iter().filter(|r| live(r)).count() == 1 {
        return results.into_iter().find(live).unwrap_or_default();
    }
    let errors: Vec<Value> = results.iter().map(|r| Value::Array(r.iter().map(Issue::finalize).collect())).collect();
    vec![Issue::new(json!({"code": "invalid_union", "errors": errors}), "Invalid input", false)]
}

/// `RequestIdSchema` and `ProgressTokenSchema`: `z.union([z.string(), z.number().int()])`.
fn id(v: Option<&Value>) -> Vec<Issue> {
    union(v, &[string, int])
}

/// `$ZodObject`: each shape key in order (an absent optional key is
/// skipped), then a strict object's other keys in `for...in` order as one
/// `unrecognized_keys` issue.
fn object(v: Option<&Value>, shape: &[(&str, bool, Check)], strict: bool) -> Vec<Issue> {
    let Some(o) = v.and_then(Value::as_object) else { return vec![invalid_type("object", v)] };
    let mut issues = vec![];
    for (key, optional, check) in shape {
        let value = o.get(*key);
        if value.is_none() && *optional {
            continue;
        }
        issues.extend(check(value).into_iter().map(|mut i| {
            i.path.insert(0, json!(key));
            i
        }));
    }
    let keys: Vec<&String> = js_keys(o).into_iter().filter(|k| !shape.iter().any(|(s, _, _)| s == k)).collect();
    if strict && !keys.is_empty() {
        let quoted: Vec<String> = keys.iter().map(|k| format!("\"{k}\"")).collect();
        let message = format!("Unrecognized key{}: {}", if keys.len() > 1 { "s" } else { "" }, quoted.join(", "));
        issues.push(Issue::new(json!({"code": "unrecognized_keys", "keys": keys}), message, true));
    }
    issues
}

/// An object's keys as `for...in` walks them: array indices in ascending
/// order, then the rest in insertion order.
fn js_keys(o: &Map<String, Value>) -> Vec<&String> {
    let canonical = |k: &str| k.bytes().all(|b| b.is_ascii_digit()) && (k == "0" || !k.starts_with('0'));
    let index = |k: &str| k.parse::<u32>().ok().filter(|n| canonical(k) && *n < u32::MAX);
    let mut indices: Vec<(u32, &String)> = o.keys().filter_map(|k| index(k).map(|n| (n, k))).collect();
    indices.sort_by_key(|(n, _)| *n);
    indices.into_iter().map(|(_, k)| k).chain(o.keys().filter(|k| index(k).is_none())).collect()
}

/// `RequestMetaSchema`, a loose object.
fn meta(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("progressToken", true, id), (RELATED_TASK, true, related_task)], false)
}

/// `RelatedTaskMetadataSchema`.
fn related_task(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("taskId", false, string)], false)
}

/// `BaseRequestParamsSchema.loose()` and `NotificationsParamsSchema.loose()`.
fn params(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("_meta", true, meta)], false)
}

/// `ResultSchema`; its `_meta`'s server identity is `.catch(undefined)`, so
/// only `_meta` itself is checked.
fn result(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("_meta", true, |m| object(m, &[], false))], false)
}

fn error(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("code", false, int), ("message", false, string), ("data", true, any)], false)
}

fn request(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("jsonrpc", false, jsonrpc), ("id", false, id), ("method", false, string), ("params", true, params)], true)
}

fn notification(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("jsonrpc", false, jsonrpc), ("method", false, string), ("params", true, params)], true)
}

fn result_response(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("jsonrpc", false, jsonrpc), ("id", false, id), ("result", false, result)], true)
}

fn error_response(v: Option<&Value>) -> Vec<Issue> {
    object(v, &[("jsonrpc", false, jsonrpc), ("id", true, id), ("error", false, error)], true)
}

/// The `ZodError` message for a message that fails `JSONRPCMessageSchema`,
/// `None` for a valid one.
pub fn issues(v: &Value) -> Option<String> {
    let issues = union(Some(v), &[request, notification, result_response, error_response]);
    if issues.is_empty() {
        return None;
    }
    let all: Vec<Value> = issues.iter().map(Issue::finalize).collect();
    Some(serde_json::to_string_pretty(&all).unwrap_or_default())
}

/// A valid request or notification: its id (null for a notification), its
/// method and its params as handlers see them.
pub fn call(v: &Value) -> Option<(Value, String, Option<Value>)> {
    let method = v.get("method")?.as_str()?.to_string();
    if issues(v).is_some() {
        return None;
    }
    let id = v.get("id").cloned().map_or(Value::Null, settle);
    Some((id, method, v.get("params").cloned().map(settle)))
}

/// A value as JavaScript holds it, in serde's terms: an integral number in
/// the safe range is one integer whatever its spelling (`1.0` is `1`), and
/// an infinity is the `null` that `JSON.stringify` writes for it.
fn settle(v: Value) -> Value {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() <= MAX_SAFE => json!(f as i64),
            _ => Value::Number(n),
        },
        Value::String(_) if number(Some(&v)).is_some() => Value::Null,
        Value::Array(items) => Value::Array(items.into_iter().map(settle).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, settle(v))).collect()),
        v => v,
    }
}

/// `ProgressTokenSchema` accepts the token.
pub fn progress_token_ok(token: &Value) -> bool {
    id(Some(token)).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(line: &str) -> Value {
        serde_json::from_str(&issues(&parse(line).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn a_lone_live_branch_is_reported_in_place_of_the_union() {
        let d = dump(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#);
        assert_eq!(d, json!([{"code": "unrecognized_keys", "keys": ["id"], "path": [], "message": "Unrecognized key: \"id\""}]));
        let d = dump(r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":5}}"#);
        assert_eq!(d[0]["code"], "invalid_union");
        assert_eq!(d[0]["errors"][0][0]["path"], json!(["params", "_meta"]));
        assert_eq!(d[0]["errors"][1][1]["keys"], json!(["id"]));
    }

    #[test]
    fn numbers_past_f64_are_infinity() {
        assert!(parse(r#"{"x":1e400}"#).is_some());
        assert!(parse(r#"{"x":+1e400}"#).is_none());
        assert!(parse(r#"{"x":01e400}"#).is_none());
        assert!(parse(r#"{"x":"1e400"#).is_none());
        let token = dump(r#"{"jsonrpc":"2.0","method":"x","params":{"_meta":{"progressToken":-1e400}}}"#);
        let nested = &token[0]["errors"][1][0];
        assert_eq!(nested["path"], json!(["params", "_meta", "progressToken"]));
        assert_eq!(nested["errors"][1][0]["received"], "-Infinity");
        assert_eq!(nested["errors"][0][0]["message"], "Invalid input: expected string, received -Infinity");
        let (id, _, params) = call(&parse(r#"{"jsonrpc":"2.0","id":2.0,"method":"x","params":{"a":[1e999],"b":"1e400"}}"#).unwrap()).unwrap();
        assert_eq!(id, json!(2));
        assert_eq!(params, Some(json!({"a": [null], "b": "1e400"})));
    }

    #[test]
    fn unrecognized_keys_follow_for_in_order() {
        let d = dump(r#"{"jsonrpc":"2.0","method":"x","z":1,"10":1,"+3":1,"2":1,"01":1,"4294967295":1,"__proto__":1}"#);
        assert_eq!(d[0]["keys"], json!(["2", "10", "z", "+3", "01", "4294967295", "__proto__"]));
    }
}
