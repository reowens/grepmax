//! The 2026-07-28 protocol revision's wire rules from
//! `@modelcontextprotocol/server` 2.4.0, as `serveStdio` applies them: the
//! per-request `_meta` envelope (`core-internal/src/shared/envelope.ts`, the
//! era codec's `validateEnvelopeMeta` and `checkInboundEnvelope` in
//! `wire/rev2026-07-28/codec.ts`), the result stamp (`encodeContract.ts`),
//! the `subscriptions/listen` filter (`src/server/listenRouter.ts`) and the
//! stdio transport's drop of a bad `_meta.progressToken`.

use super::message;
use super::rpc::type_issue;
use crate::cli::js_json;
use serde_json::{Map, Value, json};

/// `SUPPORTED_MODERN_PROTOCOL_VERSIONS`.
pub const MODERN: &str = "2026-07-28";
pub const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
pub const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
const LOG_LEVELS: [&str; 8] = ["debug", "info", "notice", "warning", "error", "critical", "alert", "emergency"];

/// `requestMetaOf(params)`.
pub fn meta_of(params: Option<&Value>) -> Option<&Map<String, Value>> {
    params?.as_object()?.get("_meta")?.as_object()
}

/// `hasEnvelopeClaim(params)`: the protocol-version key is present.
pub fn has_claim(params: Option<&Value>) -> bool {
    meta_of(params).is_some_and(|m| m.contains_key(PROTOCOL_VERSION))
}

/// `envelopeClaimVersion(params)`.
pub fn claim_version(params: Option<&Value>) -> Option<&str> {
    js_json::str_of(meta_of(params)?.get(PROTOCOL_VERSION)?)
}

/// `carriesValidModernEnvelopeClaim(params)`, with `isModernProtocolVersion`'s
/// string comparison against `FIRST_MODERN_PROTOCOL_VERSION` (`protocolEras.ts`).
pub fn valid_modern_claim(params: Option<&Value>) -> bool {
    claim_version(params).is_some_and(|v| v >= MODERN) && meta_of(params).is_some_and(|m| envelope_issues(m).is_empty())
}

/// (dotted key, message) pairs, as `validateEnvelopeMeta` keys zod's issues.
type Issues = Vec<(String, String)>;
/// One zod schema's parse of a value at a dotted path; `None` is undefined.
type Check = fn(Option<&Value>, &str, &mut Issues);

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

fn invalid(expected: &str, v: Option<&Value>, path: &str, out: &mut Issues) {
    out.push((path.to_string(), type_issue(expected, &[], v)["message"].as_str().unwrap_or("").to_string()));
}

fn string(v: Option<&Value>, path: &str, out: &mut Issues) {
    if v.and_then(js_json::str_of).is_none() {
        invalid("string", v, path, out);
    }
}

fn boolean(v: Option<&Value>, path: &str, out: &mut Issues) {
    if !v.is_some_and(Value::is_boolean) {
        invalid("boolean", v, path, out);
    }
}

/// `z.enum(options)`.
fn one_of(v: Option<&Value>, path: &str, out: &mut Issues, options: &[&str]) {
    if !v.and_then(Value::as_str).is_some_and(|s| options.contains(&s)) {
        let quoted: Vec<String> = options.iter().map(|o| format!("\"{o}\"")).collect();
        out.push((path.to_string(), format!("Invalid option: expected one of {}", quoted.join("|"))));
    }
}

/// `z.object(shape)` over an object's fields, in the shape's order; a field
/// marked optional is skipped when absent, and unknown keys pass.
fn fields(o: &Map<String, Value>, path: &str, out: &mut Issues, shape: &[(&str, bool, Check)]) {
    for (key, optional, check) in shape {
        match o.get(*key) {
            None if *optional => {}
            v => check(v, &join(path, key), out),
        }
    }
}

fn object(v: Option<&Value>, path: &str, out: &mut Issues, shape: &[(&str, bool, Check)]) {
    match v.and_then(Value::as_object) {
        Some(o) => fields(o, path, out, shape),
        None => invalid("object", v, path, out),
    }
}

/// `z.record(z.string(), value)`, walking `Reflect.ownKeys`: canonical array
/// indexes first, ascending, then the other keys in insertion order, with
/// `__proto__` skipped.
fn record(v: Option<&Value>, path: &str, out: &mut Issues, value: Check) {
    let Some(o) = v.and_then(Value::as_object) else { return invalid("record", v, path, out) };
    let index = |k: &str| k.parse::<u32>().ok().filter(|n| *n < u32::MAX && n.to_string() == k);
    let mut entries: Vec<(&String, &Value)> = o.iter().filter(|(k, _)| *k != "__proto__").collect();
    entries.sort_by_key(|(k, _)| index(k).map_or((1, 0), |n| (0, n)));
    entries.into_iter().for_each(|(k, x)| value(Some(x), &join(path, k), out));
}

fn array(v: Option<&Value>, path: &str, out: &mut Issues, item: Check) {
    match v.and_then(Value::as_array) {
        Some(a) => a.iter().enumerate().for_each(|(i, x)| item(Some(x), &join(path, &i.to_string()), out)),
        None => invalid("array", v, path, out),
    }
}

/// `JSONObjectSchema`: a record of `JSONValueSchema`, which every parsed
/// JSON value satisfies.
fn json_object(v: Option<&Value>, path: &str, out: &mut Issues) {
    record(v, path, out, |_, _, _| {});
}

/// `experimental` and `extensions`: records of JSON objects.
fn json_objects(v: Option<&Value>, path: &str, out: &mut Issues) {
    record(v, path, out, json_object);
}

/// `IconSchema`.
fn icon(v: Option<&Value>, path: &str, out: &mut Issues) {
    let strings: Check = |v, path, out| array(v, path, out, string);
    let theme: Check = |v, path, out| one_of(v, path, out, &["light", "dark"]);
    object(v, path, out, &[("src", false, string), ("mimeType", true, string), ("sizes", true, strings), ("theme", true, theme)]);
}

/// `ImplementationSchema`: `BaseMetadataSchema` extended with
/// `IconsSchema`, so `icons` follows `title`.
fn implementation(v: Option<&Value>, path: &str, out: &mut Issues) {
    let icons: Check = |v, path, out| array(v, path, out, icon);
    object(v, path, out, &[
        ("name", false, string), ("title", true, string), ("icons", true, icons), ("version", false, string),
        ("websiteUrl", true, string), ("description", true, string),
    ]);
}

/// `FormElicitationCapabilitySchema`: `z.intersection` reports its left
/// side's issues, then its right side's.
fn form_elicitation(v: Option<&Value>, path: &str, out: &mut Issues) {
    object(v, path, out, &[("applyDefaults", true, boolean)]);
    json_object(v, path, out);
}

/// `ElicitationCapabilitySchema`: an empty object is preprocessed to
/// `{form: {}}`, then the intersection of the form/url object and a JSON
/// object.
fn elicitation(v: Option<&Value>, path: &str, out: &mut Issues) {
    let filled = json!({"form": {}});
    let v = if v.and_then(Value::as_object).is_some_and(Map::is_empty) { Some(&filled) } else { v };
    object(v, path, out, &[("form", true, form_elicitation), ("url", true, json_object)]);
    json_object(v, path, out);
}

/// `ClientCapabilities2026Schema`: the 2025 client capabilities without
/// `tasks`, which is stripped.
fn capabilities(v: Option<&Value>, path: &str, out: &mut Issues) {
    let sampling: Check = |v, path, out| object(v, path, out, &[("context", true, json_object), ("tools", true, json_object)]);
    let roots: Check = |v, path, out| object(v, path, out, &[("listChanged", true, boolean)]);
    object(v, path, out, &[
        ("experimental", true, json_objects), ("sampling", true, sampling), ("elicitation", true, elicitation),
        ("roots", true, roots), ("extensions", true, json_objects),
    ]);
}

/// `RequestMetaEnvelopeSchema.safeParse(meta)`'s issues
/// (`wire/rev2026-07-28/buildSchemas.ts`), in zod's order. `progressToken`
/// never fails here: the transport drops a message whose token is invalid
/// first.
fn schema_issues(meta: &Map<String, Value>) -> Issues {
    let log_level: Check = |v, path, out| one_of(v, path, out, &LOG_LEVELS);
    let mut issues = vec![];
    fields(meta, "", &mut issues, &[
        ("progressToken", true, |_, _, _| {}), (PROTOCOL_VERSION, false, string), (CLIENT_INFO, true, implementation),
        (CLIENT_CAPABILITIES, false, capabilities), (LOG_LEVEL, true, log_level),
    ]);
    issues
}

/// `validateEnvelopeMeta(meta)`: missing required keys first, then the
/// schema's issues for the keys present.
pub fn envelope_issues(meta: &Map<String, Value>) -> Vec<(String, String)> {
    let missing: Vec<(String, String)> =
        [PROTOCOL_VERSION, CLIENT_CAPABILITIES].iter().filter(|k| !meta.contains_key(**k)).map(|k| (k.to_string(), "missing".to_string())).collect();
    let rest = schema_issues(meta).into_iter().filter(|(k, _)| !missing.iter().any(|(m, _)| m == k));
    missing.iter().cloned().chain(rest).collect()
}

/// The 2026 codec's `checkInboundEnvelope` on what `liftWireOnlyMaterial`
/// lifted: the reserved `_meta` keys, all messages joined.
pub fn inbound_envelope_error(params: Option<&Value>) -> Option<String> {
    let reserved = [PROTOCOL_VERSION, CLIENT_INFO, CLIENT_CAPABILITIES, LOG_LEVEL];
    let envelope: Map<String, Value> =
        meta_of(params).into_iter().flatten().filter(|(k, _)| reserved.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    if envelope.is_empty() {
        return Some(
            "Request is missing the required _meta envelope for protocol revision 2026-07-28 (io.modelcontextprotocol/protocolVersion, io.modelcontextprotocol/clientCapabilities)".into(),
        );
    }
    let issues = schema_issues(&envelope);
    (!issues.is_empty()).then(|| {
        let messages: Vec<String> = issues.into_iter().map(|(_, m)| m).collect();
        format!("Invalid _meta envelope for protocol revision 2026-07-28: {}", messages.join("; "))
    })
}

/// `liftWireOnlyMaterial`: the reserved envelope keys leave `_meta`, and an
/// emptied `_meta` leaves the params, so handlers see the 2025 shape.
pub fn lift(params: Option<Value>) -> Option<Value> {
    let mut params = params?;
    if let Some(p) = params.as_object_mut()
        && let Some(Value::Object(meta)) = p.get_mut("_meta")
    {
        for key in [PROTOCOL_VERSION, CLIENT_INFO, CLIENT_CAPABILITIES, LOG_LEVEL] {
            meta.shift_remove(key);
        }
        if meta.is_empty() {
            p.shift_remove("_meta");
        }
    }
    Some(params)
}

/// The 2026 codec's `encodeResult`: `resultType`, the cache fields on
/// `tools/list` and `server/discover`, then the server identity in `_meta`.
pub fn stamp(method: &str, mut result: Value, server_info: Value) -> Value {
    let Some(r) = result.as_object_mut() else { return result };
    if !r.contains_key("resultType") {
        r.insert("resultType".into(), json!("complete"));
    }
    if matches!(method, "tools/list" | "server/discover") {
        r.insert("ttlMs".into(), json!(0));
        r.insert("cacheScope".into(), json!("private"));
    }
    match r.get_mut("_meta") {
        None => {
            r.insert("_meta".into(), json!({SERVER_INFO: server_info}));
        }
        Some(Value::Object(meta)) if meta.get(SERVER_INFO).is_none_or(Value::is_null) => {
            meta.insert(SERVER_INFO.into(), server_info);
        }
        _ => {}
    }
    result
}

/// `parseListenFilter` then `honoredSubset` against `{tools: {listChanged:
/// true}}`: `None` when `notifications` is absent or not a filter.
pub fn listen_filter(params: Option<&Value>) -> Option<Value> {
    let filter = params?.get("notifications")?.as_object()?;
    for key in ["toolsListChanged", "promptsListChanged", "resourcesListChanged"] {
        if filter.get(key).is_some_and(|v| !v.is_boolean()) {
            return None;
        }
    }
    if let Some(subs) = filter.get("resourceSubscriptions")
        && !subs.as_array().is_some_and(|a| a.iter().all(|s| js_json::str_of(s).is_some()))
    {
        return None;
    }
    let mut honored = Map::new();
    if filter.get("toolsListChanged") == Some(&json!(true)) {
        honored.insert("toolsListChanged".into(), json!(true));
    }
    Some(Value::Object(honored))
}

/// The stdio transport's drop of a message whose `params._meta.progressToken`
/// fails `ProgressTokenSchema`: the zod issues `onerror` prints for it
/// (`message::issues`).
pub fn bad_progress_token(v: &Value) -> Option<String> {
    let token = v.get("params")?.get("_meta")?.get("progressToken")?;
    if message::progress_token_ok(token) {
        return None;
    }
    message::issues(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_issues_follow_the_schema_order() {
        let meta = json!({PROTOCOL_VERSION: MODERN, CLIENT_CAPABILITIES: "x", CLIENT_INFO: {"name": 1}, LOG_LEVEL: "loud"});
        let issues = envelope_issues(meta.as_object().unwrap());
        let keys: Vec<&str> = issues.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, [format!("{CLIENT_INFO}.name").as_str(), &format!("{CLIENT_INFO}.version"), CLIENT_CAPABILITIES, LOG_LEVEL]);
        let missing = envelope_issues(json!({PROTOCOL_VERSION: MODERN}).as_object().unwrap());
        assert_eq!(missing, [(CLIENT_CAPABILITIES.to_string(), "missing".to_string())]);
    }

    #[test]
    fn stamp_adds_the_cache_fields_only_to_cacheable_results() {
        let info = json!({"name": "gmax", "version": "1"});
        let listed = stamp("tools/list", json!({"tools": []}), info.clone());
        assert_eq!(serde_json::to_string(&listed).unwrap(), r#"{"tools":[],"resultType":"complete","ttlMs":0,"cacheScope":"private","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"gmax","version":"1"}}}"#);
        let called = stamp("tools/call", json!({"content": []}), info);
        assert_eq!(serde_json::to_string(&called).unwrap(), r#"{"content":[],"resultType":"complete","_meta":{"io.modelcontextprotocol/serverInfo":{"name":"gmax","version":"1"}}}"#);
    }

    #[test]
    fn a_valid_progress_token_is_not_dropped() {
        assert!(bad_progress_token(&json!({"jsonrpc": "2.0", "id": 1, "method": "x", "params": {"_meta": {"progressToken": 7}}})).is_none());
        assert!(bad_progress_token(&json!({"jsonrpc": "2.0", "id": 1, "method": "x", "params": {"_meta": {"progressToken": 1.5}}})).is_some());
    }

    #[test]
    fn a_notification_out_of_range_reports_only_its_token() {
        let dump = |v: Value| serde_json::from_str::<Value>(&bad_progress_token(&v).unwrap()).unwrap();
        let notification = dump(json!({"jsonrpc": "2.0", "method": "x", "params": {"_meta": {"progressToken": 9007199254740992_u64}}}));
        assert_eq!(notification.as_array().unwrap().len(), 1);
        assert_eq!(notification[0]["code"], "too_big");
        let request = dump(json!({"jsonrpc": "2.0", "id": 1, "method": "x", "params": {"_meta": {"progressToken": -9007199254740992_i64}}}));
        assert_eq!(request[0]["code"], "invalid_union");
        assert_eq!(request[0]["errors"][0][0]["code"], "too_small");
    }

    #[test]
    fn nested_capabilities_and_icons_are_checked_in_zod_order() {
        let meta = json!({PROTOCOL_VERSION: MODERN,
            CLIENT_INFO: {"name": "c", "icons": [{"src": 1, "theme": "x"}], "version": "1"},
            CLIENT_CAPABILITIES: {"experimental": {"b": 1, "0": 2, "__proto__": 3}, "elicitation": [], "roots": {"listChanged": 1}, "tasks": 5}});
        let issues = envelope_issues(meta.as_object().unwrap());
        let got: Vec<(&str, &str)> = issues.iter().map(|(k, p)| (k.strip_prefix("io.modelcontextprotocol/").unwrap(), p.as_str())).collect();
        assert_eq!(got, [
            ("clientInfo.icons.0.src", "Invalid input: expected string, received number"),
            ("clientInfo.icons.0.theme", "Invalid option: expected one of \"light\"|\"dark\""),
            ("clientCapabilities.experimental.0", "Invalid input: expected record, received number"),
            ("clientCapabilities.experimental.b", "Invalid input: expected record, received number"),
            ("clientCapabilities.elicitation", "Invalid input: expected object, received array"),
            ("clientCapabilities.elicitation", "Invalid input: expected record, received array"),
            ("clientCapabilities.roots.listChanged", "Invalid input: expected boolean, received number"),
        ]);
        let empty = json!({PROTOCOL_VERSION: MODERN, CLIENT_CAPABILITIES: {"elicitation": {}}});
        assert!(envelope_issues(empty.as_object().unwrap()).is_empty());
    }
}
