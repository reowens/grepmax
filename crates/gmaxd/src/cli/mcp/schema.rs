//! zod 4's parse of a tool's input object, driven by the JSON Schema the
//! catalog advertises (the SDK's `validateStandardSchema`): the same issue
//! messages, joined as `path: message, ...`, and unknown keys stripped.

use serde_json::{Map, Value};

/// zod's `parsedType` name for a value.
fn received(v: Option<&Value>) -> &'static str {
    match v {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn check(schema: &Value, v: Option<&Value>, path: String, issues: &mut Vec<String>) {
    let at = |m: String| if path.is_empty() { m } else { format!("{path}: {m}") };
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !v.is_some_and(|v| options.contains(v)) {
            let list: Vec<String> = options.iter().map(|o| o.to_string()).collect();
            issues.push(at(format!("Invalid option: expected one of {}", list.join("|"))));
        }
        return;
    }
    let ty = schema.get("type").and_then(Value::as_str).unwrap_or("");
    if received(v) != ty {
        issues.push(at(format!("Invalid input: expected {ty}, received {}", received(v))));
        return;
    }
    let len = |key: &str| schema.get(key).and_then(Value::as_u64);
    match v {
        Some(Value::String(s)) => {
            let n = s.encode_utf16().count() as u64;
            if let Some(min) = len("minLength").filter(|m| n < *m) {
                issues.push(at(format!("Too small: expected string to have >={min} characters")));
            } else if let Some(max) = len("maxLength").filter(|m| n > *m) {
                issues.push(at(format!("Too big: expected string to have <={max} characters")));
            }
        }
        Some(Value::Array(items)) => {
            if let Some(item) = schema.get("items") {
                for (i, x) in items.iter().enumerate() {
                    let p = if path.is_empty() { i.to_string() } else { format!("{path}.{i}") };
                    check(item, Some(x), p, issues);
                }
            }
            let n = items.len() as u64;
            if let Some(min) = len("minItems").filter(|m| n < *m) {
                issues.push(at(format!("Too small: expected array to have >={min} items")));
            } else if let Some(max) = len("maxItems").filter(|m| n > *m) {
                issues.push(at(format!("Too big: expected array to have <={max} items")));
            }
        }
        _ => {}
    }
}

/// The parsed arguments, or the issues text after `Invalid arguments for tool X: `.
pub fn parse_args(schema: &Value, args: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let required: Vec<&str> =
        schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut issues = vec![];
    let mut parsed = Map::new();
    let empty = Map::new();
    for (key, prop) in schema.get("properties").and_then(Value::as_object).unwrap_or(&empty) {
        match args.get(key) {
            None if !required.contains(&key.as_str()) => {}
            v => {
                let before = issues.len();
                check(prop, v, key.clone(), &mut issues);
                if issues.len() == before
                    && let Some(v) = v
                {
                    parsed.insert(key.clone(), v.clone());
                }
            }
        }
    }
    if issues.is_empty() { Ok(parsed) } else { Err(issues.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_match_zod() {
        let schema = json!({"type":"object","properties":{
            "symbol":{"type":"string"},"direction":{"type":"string","enum":["callers","callees"]},
            "max_hops":{"type":"number"},"files":{"type":"array","items":{"type":"string"}}},"required":["symbol"]});
        let args = json!({"symbol":1,"direction":"up","max_hops":"2","files":[1,"a"],"extra":true});
        assert_eq!(
            parse_args(&schema, args.as_object().unwrap()).unwrap_err(),
            "symbol: Invalid input: expected string, received number, direction: Invalid option: expected one of \"callers\"|\"callees\", max_hops: Invalid input: expected number, received string, files.0: Invalid input: expected string, received number"
        );
        let ok = parse_args(&schema, json!({"symbol":"s","extra":1}).as_object().unwrap()).unwrap();
        assert_eq!(Value::Object(ok), json!({"symbol":"s"}));
        assert_eq!(
            parse_args(&schema, &Map::new()).unwrap_err(),
            "symbol: Invalid input: expected string, received undefined"
        );
    }
}
