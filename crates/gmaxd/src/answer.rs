//! The search answer's optional parts (`src/lib/daemon/search-handler.ts`):
//! inline skeletons for the top files and a 1-hop graph for the query, in
//! Node's key order (`ok`, `data`, `warnings`, `diagnostics`, `indexState`,
//! `skeletons`, `graph`).

use serde_json::{Map, Value};

/// The distinct result paths whose skeletons are fetched: the chunk's `path`,
/// else `metadata.path`, up to `skeletonLimit` when it is a number above 0,
/// else 5.
pub fn skeleton_paths(data: &[Value], skeleton_limit: Option<&Value>) -> Vec<String> {
    let limit = match skeleton_limit.and_then(Value::as_f64) {
        Some(n) if n > 0.0 => n,
        _ => 5.0,
    };
    let mut seen: Vec<String> = Vec::new();
    for chunk in data {
        let path = match chunk.get("path") {
            Some(Value::Null) | None => chunk.get("metadata").and_then(|m| m.get("path")),
            p => p,
        };
        let Some(p) = path.and_then(Value::as_str).filter(|p| !p.is_empty()) else { continue };
        if seen.iter().any(|s| s == p) {
            continue;
        }
        seen.push(p.to_string());
        if seen.len() as f64 > limit {
            seen.pop();
            break;
        }
    }
    seen
}

/// Adds the skeletons that were found (the key is left out when none were)
/// and the graph (left out when it could not be built), after `indexState`.
pub fn attach(resp: &mut Map<String, Value>, skeletons: Option<Map<String, Value>>, graph: Option<Value>) {
    if let Some(s) = skeletons.filter(|s| !s.is_empty()) {
        resp.insert("skeletons".into(), Value::Object(s));
    }
    if let Some(g) = graph {
        resp.insert("graph".into(), g);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk(path: &str) -> Value {
        json!({"type": "text", "metadata": {"path": path}})
    }

    #[test]
    fn skeleton_paths_are_distinct_and_capped() {
        let data = vec![chunk("/r/a.ts"), chunk("/r/a.ts"), chunk("/r/b.ts"), chunk(""), chunk("/r/c.ts")];
        assert_eq!(skeleton_paths(&data, None), vec!["/r/a.ts", "/r/b.ts", "/r/c.ts"]);
        assert_eq!(skeleton_paths(&data, Some(&json!(2))), vec!["/r/a.ts", "/r/b.ts"]);
        assert_eq!(skeleton_paths(&data, Some(&json!(1.5))), vec!["/r/a.ts"]);
        assert_eq!(skeleton_paths(&data, Some(&json!(0))).len(), 3);
        assert_eq!(skeleton_paths(&data, Some(&json!("2"))).len(), 3);
        let top = vec![json!({"path": "/r/top.ts", "metadata": {"path": "/r/other.ts"}})];
        assert_eq!(skeleton_paths(&top, None), vec!["/r/top.ts"]);
        let many: Vec<Value> = (0..8).map(|i| chunk(&format!("/r/{i}.ts"))).collect();
        assert_eq!(skeleton_paths(&many, None).len(), 5);
    }

    #[test]
    fn attach_keeps_node_key_order_and_omissions() {
        let mut resp = Map::new();
        resp.insert("ok".into(), json!(true));
        resp.insert("data".into(), json!([]));
        resp.insert("indexState".into(), json!({}));
        let mut sk = Map::new();
        sk.insert("/r/a.ts".into(), json!("// skeleton"));
        attach(&mut resp, Some(sk), Some(json!({"center": null})));
        assert_eq!(resp.keys().collect::<Vec<_>>(), vec!["ok", "data", "indexState", "skeletons", "graph"]);
        let mut resp = Map::new();
        resp.insert("ok".into(), json!(true));
        attach(&mut resp, Some(Map::new()), None);
        assert_eq!(resp.keys().collect::<Vec<_>>(), vec!["ok"]);
    }
}
