//! `executeServerSearch` (`src/commands/search-output.ts`): a per-project
//! `gmax serve` answers the search over loopback HTTP and it is drawn here.
//! The server path skips the query log, the staleness hints, the `--name`
//! filter, the index-state footer, `--symbol`, `--context-for-llm` and the
//! imports and explain lines of the text view. Anything that fails (no
//! connection, a status outside 2xx, a body `JSON.parse` throws on, a health
//! check without the capability asked for, `results` not an array) falls back
//! to the normal search, as Node's `fetch` path does.

use super::common::{flag, opt_list, opt_str, parse_int, resolve_contained_file};
use super::search_format::{format_agent_search_results, format_compact_table, format_text_results, result_count_header, to_compact_hits, to_text_results};
use super::search_libs::{extract_imports, format_search_warnings};
use super::search_render::output_skeleton_files;
use crate::cli::out::{self, log};
use crate::cli::parse::Invocation;
use crate::cli::store_access::js_string;
use crate::walk::node_path;
use indexmap::IndexSet;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

/// undici's header and body timeouts.
const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

/// The fetch standard's bad ports, which `fetch` refuses before connecting.
const BAD_PORTS: &[u16] = &[
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119,
    123, 135, 137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990,
    993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

pub(super) struct ServerSearch<'a> {
    pub inv: &'a Invocation,
    /// The registry entry's `port`.
    pub port: Option<&'a Value>,
    pub pattern: &'a str,
    /// `containedExecPath`: the scope's path prefix when a `[path]` was given
    /// and `--in` was not.
    pub exec_path: Option<String>,
    pub root: &'a str,
    pub per_file: Option<i64>,
    pub min_score: f64,
}

/// The port `http://127.0.0.1:${port}` names, `None` where the URL is
/// invalid or `fetch` refuses it.
fn url_port(port: Option<&Value>) -> Option<u16> {
    let text = port.map(js_string).unwrap_or_else(|| "undefined".into());
    let port = if text.is_empty() {
        80
    } else if text.bytes().all(|b| b.is_ascii_digit()) {
        let digits = text.trim_start_matches('0');
        let n: u32 = if digits.is_empty() { 0 } else if digits.len() > 5 { return None } else { digits.parse().ok()? };
        u16::try_from(n).ok()?
    } else {
        return None;
    };
    (!BAD_PORTS.contains(&port)).then_some(port)
}

/// 1 request on its own connection; the status and body, `None` where
/// `fetch` would throw.
fn request(port: u16, method: &str, target: &str, body: Option<&str>) -> Option<(u16, Vec<u8>)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(FETCH_TIMEOUT)).ok()?;
    let mut head = format!("{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: */*\r\nConnection: close\r\n");
    if let Some(b) = body {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    head.push_str(body.unwrap_or(""));
    stream.write_all(head.as_bytes()).ok()?;
    read_response(&mut stream)
}

fn read_response(stream: &mut impl Read) -> Option<(u16, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut fill = |buf: &mut Vec<u8>| -> Option<bool> {
        let n = stream.read(&mut chunk).ok()?;
        buf.extend_from_slice(&chunk[..n]);
        Some(n > 0)
    };
    loop {
        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
            if !fill(&mut buf)? {
                return None;
            }
            continue;
        };
        let header = String::from_utf8_lossy(&buf[..end]).into_owned();
        let mut rest = buf.split_off(end + 4);
        let status: u16 = header.split(' ').nth(1)?.parse().ok()?;
        if (100..200).contains(&status) {
            buf = rest;
            continue;
        }
        let field = |name: &str| {
            header.split("\r\n").skip(1).find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
            })
        };
        if status == 204 || status == 304 {
            return Some((status, vec![]));
        }
        if field("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().ends_with("chunked")) {
            return Some((status, dechunk(&mut rest, &mut fill)?));
        }
        if let Some(len) = field("content-length") {
            let len: usize = len.parse().ok()?;
            while rest.len() < len {
                if !fill(&mut rest)? {
                    return None;
                }
            }
            rest.truncate(len);
            return Some((status, rest));
        }
        while fill(&mut rest)? {}
        return Some((status, rest));
    }
}

fn dechunk(buf: &mut Vec<u8>, fill: &mut impl FnMut(&mut Vec<u8>) -> Option<bool>) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = loop {
            if let Some(i) = buf.windows(2).position(|w| w == b"\r\n") {
                break i;
            }
            if !fill(buf)? {
                return None;
            }
        };
        let size_text = String::from_utf8_lossy(&buf[..line_end]).into_owned();
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        buf.drain(..line_end + 2);
        if size == 0 {
            return Some(body);
        }
        while buf.len() < size + 2 {
            if !fill(buf)? {
                return None;
            }
        }
        body.extend_from_slice(&buf[..size]);
        buf.drain(..size + 2);
    }
}

/// `response.json()`: UTF-8 with a leading BOM dropped, then `JSON.parse`.
fn json_body(bytes: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes);
    crate::cli::js_json::parse(text.strip_prefix('\u{feff}').unwrap_or(&text))
}

fn ok(status: u16) -> bool {
    (200..300).contains(&status)
}

impl ServerSearch<'_> {
    fn body(&self) -> String {
        let inv = self.inv;
        let limit = parse_int(opt_str(inv, "m").unwrap_or("5"));
        let mut b = Map::new();
        b.insert("query".into(), json!(self.pattern));
        b.insert("limit".into(), serde_json::Number::from_f64(limit).map(Value::Number).unwrap_or(Value::Null));
        if let Some(n) = self.per_file {
            b.insert("maxPerFile".into(), json!(n));
        }
        if inv.opts.get("history") == Some(&Value::Bool(true)) {
            b.insert("history".into(), json!(true));
        }
        if let Some(p) = &self.exec_path {
            b.insert("path".into(), json!(node_path::relative(self.root, &node_path::resolve(p))));
        }
        for k in ["in", "exclude"] {
            if inv.opts.get(k).is_some_and(|v| !v.is_null()) {
                b.insert(k.into(), json!(opt_list(inv, k)));
            }
        }
        for k in ["file", "lang", "role"] {
            if let Some(v) = opt_str(inv, k) {
                b.insert(k.into(), json!(v));
            }
        }
        out::json_stringify(&Value::Object(b))
    }

    /// `Some(exit code)` when the server answered and the search is drawn,
    /// `None` to fall back to the normal search. `answered` runs once a body
    /// is read, before its warnings print.
    pub fn run(&self, answered: impl FnOnce()) -> Option<i32> {
        let port = url_port(self.port)?;
        let history = self.inv.opts.get("history") == Some(&Value::Bool(true));
        if self.per_file.is_some() || history {
            let (status, bytes) = request(port, "GET", "/health", None)?;
            if !ok(status) {
                return None;
            }
            let caps = json_body(&bytes)?;
            if caps.is_null() {
                return None;
            }
            let cap = |k: &str| caps.get("capabilities").and_then(|c| c.get(k)).and_then(Value::as_f64) == Some(1.0);
            if (self.per_file.is_some() && !cap("perFileSearch")) || (history && !cap("historySearch")) {
                return None;
            }
        }
        let (status, bytes) = request(port, "POST", "/search", Some(&self.body()))?;
        if !ok(status) {
            return None;
        }
        let body = json_body(&bytes)?;
        if body.is_null() {
            return None;
        }
        answered();
        let agent = flag(self.inv, "agent");
        for w in format_search_warnings(body.get("warnings")) {
            out::warn(&if agent { format!("warn\t{w}") } else { format!("Warning: {w}") });
        }
        let Some(Value::Array(results)) = body.get("results") else { return None };
        if results.iter().any(Value::is_null) {
            return None;
        }
        let mut data: Vec<Value> =
            results.iter().filter(|r| r.get("score").and_then(Value::as_f64).is_none_or(|s| s >= self.min_score)).cloned().collect();
        super::common::retain_visible_chunks(&mut data);
        Some(self.draw(&data))
    }

    fn draw(&self, data: &[Value]) -> i32 {
        let inv = self.inv;
        let limit = parse_int(opt_str(inv, "m").unwrap_or("5"));
        if flag(inv, "skeleton") {
            let mut files: IndexSet<String> = IndexSet::new();
            for r in data {
                if let Some(p) = r.get("metadata").and_then(|m| m.get("path")).and_then(Value::as_str) {
                    files.insert(p.to_string());
                    if (files.len() as f64) >= limit {
                        break;
                    }
                }
            }
            return output_skeleton_files(&files.into_iter().collect::<Vec<_>>(), self.root, |_, _| None);
        }
        let no_matches = || {
            log("No matches found.");
            log("\nTry: broaden your query, use fewer keywords, or check `gmax status` to verify the project is indexed.");
            1
        };
        if flag(inv, "compact") {
            let hits = to_compact_hits(data);
            if hits.is_empty() {
                return no_matches();
            }
            log(&format_compact_table(&hits, self.root, self.pattern, out::is_tty(1), flag(inv, "plain")));
            return 0;
        }
        if data.is_empty() {
            return no_matches();
        }
        if flag(inv, "agent") {
            let mut cache: HashMap<String, String> = HashMap::new();
            let root = self.root;
            let mut imports = |indexed: &str| match resolve_contained_file(root, indexed) {
                Some(abs) if !abs.is_empty() => cache.entry(abs.clone()).or_insert_with(|| extract_imports(&abs)).clone(),
                _ => String::new(),
            };
            let hook: Option<&mut dyn FnMut(&str) -> String> = if flag(inv, "imports") { Some(&mut imports) } else { None };
            log(&format_agent_search_results(data, root, self.pattern, flag(inv, "explain"), hook));
            return 0;
        }
        log(&result_count_header(data, limit));
        log("");
        log(&format_text_results(&to_text_results(data), self.pattern, self.root, flag(inv, "content"), flag(inv, "scores")));
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_is_read_as_fetch_reads_the_url() {
        assert_eq!(url_port(Some(&json!(4444))), Some(4444));
        assert_eq!(url_port(Some(&json!("4444"))), Some(4444));
        assert_eq!(url_port(Some(&json!("004444"))), Some(4444));
        assert_eq!(url_port(Some(&json!(""))), Some(80));
        assert_eq!(url_port(Some(&json!(0))), Some(0));
        for bad in [json!(65536), json!(4444.5), json!(-1), json!(null), json!("x"), json!(6000), json!(true)] {
            assert_eq!(url_port(Some(&bad)), None, "{bad}");
        }
        assert_eq!(url_port(None), None);
    }

    #[test]
    fn responses_are_read_by_length_chunks_or_close() {
        let read = |raw: &str| read_response(&mut raw.as_bytes()).map(|(s, b)| (s, String::from_utf8(b).unwrap()));
        assert_eq!(read("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}extra"), Some((200, "{}".into())));
        assert_eq!(read("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 404 Not Found\r\ncontent-length: 1\r\n\r\nx"), Some((404, "x".into())));
        assert_eq!(read("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{\"\r\n3;x\r\na\":\r\n2\r\n1}\r\n0\r\n\r\n"), Some((200, "{\"a\":1}".into())));
        assert_eq!(read("HTTP/1.1 200 OK\r\n\r\nto the end"), Some((200, "to the end".into())));
        assert_eq!(read("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort"), None);
        assert_eq!(read("garbage"), None);
    }
}
