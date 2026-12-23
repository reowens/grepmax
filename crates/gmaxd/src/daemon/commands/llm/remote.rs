//! `src/lib/llm/remote.ts`: `GMAX_LLM_URL`, an OpenAI-style chat server gmax
//! uses instead of starting a local `llama-server`. Private networks only,
//! http or https, no key.

use super::config::LlmConfig;
use super::http;
use anyhow::{Result, anyhow, bail};
use std::net::IpAddr;
use std::time::Duration;

const PRIVATE_RANGES: &str = "loopback, 10/8, 172.16/12, 192.168/16, 100.64/10, *.ts.net, fc00::/7, fe80::/10";
const PROBE_TIMEOUT: Duration = Duration::from_millis(2000);

#[derive(Clone, Debug, PartialEq)]
pub struct LlmRemote {
    /// The base requests extend, e.g. `http://server.example.ts.net:11434/v1`.
    pub base: String,
    /// The host without IPv6 brackets.
    pub hostname: String,
    /// `host:port` as the URL names it (`url.host`), for status lines.
    pub host: String,
    pub port: u16,
    /// The base's path without a trailing slash, e.g. `/v1`.
    pub path: String,
    /// The URL is https.
    pub tls: bool,
    ip: bool,
}

/// Loopback, a private range, the tailnet's 100.64/10, ULA or link-local; a
/// mapped IPv6 address by its IPv4 part.
pub fn is_private_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 127 || a == 10 || (a == 172 && (16..32).contains(&b)) || (a == 192 && b == 168) || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_private_address(IpAddr::V4(v4)),
            None => {
                let first = v6.segments()[0];
                v6.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
            }
        },
    }
}

fn not_private(what: &str) -> anyhow::Error {
    anyhow!("GMAX_LLM_URL must point at a private network ({PRIVATE_RANGES}): {what}")
}

/// `localhost` and `*.ts.net`, taken without resolving.
fn trusted_name(hostname: &str) -> bool {
    let name = hostname.strip_suffix('.').unwrap_or(hostname);
    name == "localhost" || name.ends_with(".ts.net")
}

/// Parses `GMAX_LLM_URL`. An IP host must be private here; any other name is
/// resolved before each use ([`check_remote_host`]).
pub fn parse_llm_url(value: &str) -> Result<LlmRemote> {
    let url = url::Url::parse(value).map_err(|_| anyhow!("GMAX_LLM_URL is not a URL: \"{value}\""))?;
    let shape_error = || anyhow!("GMAX_LLM_URL must be an http:// or https:// URL with no user or password: \"{value}\"");
    let tls = url.scheme() == "https";
    if (url.scheme() != "http" && !tls) || !url.username().is_empty() || url.password().is_some() {
        return Err(shape_error());
    }
    let host_str = url.host_str().ok_or_else(shape_error)?.to_string();
    let (hostname, ip) = match url.host() {
        Some(url::Host::Ipv4(a)) => (a.to_string(), Some(IpAddr::V4(a))),
        Some(url::Host::Ipv6(a)) => (a.to_string(), Some(IpAddr::V6(a))),
        Some(url::Host::Domain(d)) => (d.to_string(), None),
        None => return Err(shape_error()),
    };
    if let Some(ip) = ip
        && !is_private_address(ip)
    {
        return Err(not_private(&format!("{host_str} is not")));
    }
    let host = match url.port() {
        Some(p) => format!("{host_str}:{p}"),
        None => host_str,
    };
    let path = url.path().trim_end_matches('/').to_string();
    Ok(LlmRemote {
        base: format!("{}://{host}{path}", url.scheme()),
        hostname,
        port: url.port_or_known_default().unwrap_or(80),
        host,
        path,
        tls,
        ip: ip.is_some(),
    })
}

impl LlmRemote {
    /// The `host:port` a connection opens.
    pub fn address(&self) -> String {
        if self.hostname.contains(':') {
            format!("[{}]:{}", self.hostname, self.port)
        } else {
            format!("{}:{}", self.hostname, self.port)
        }
    }

    /// One request to the server: plain http by the loopback client, https
    /// by `reqwest`.
    pub async fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&[u8]>, timeout: Duration) -> Result<http::Response> {
        if self.tls {
            http::request_tls(&format!("https://{}{path}", self.host), method, headers, body, timeout).await
        } else {
            http::request(&self.address(), method, path, headers, body, timeout).await
        }
    }

    fn needs_resolving(&self) -> bool {
        !self.ip && !trusted_name(&self.hostname)
    }
}

/// The resolved addresses of a name that needs resolving, judged: every one
/// must be private.
pub fn judge_addresses(remote: &LlmRemote, resolved: Result<Vec<IpAddr>>) -> Result<()> {
    let addresses = match resolved {
        Ok(a) if !a.is_empty() => a,
        _ => bail!("GMAX_LLM_URL host {} does not resolve", remote.hostname),
    };
    match addresses.iter().find(|a| !is_private_address(**a)) {
        Some(outside) => Err(not_private(&format!("{} resolves to {outside}", remote.hostname))),
        None => Ok(()),
    }
}

/// `checkRemoteHost`: a name that is not an IP, `localhost` or `*.ts.net`
/// must resolve only to private addresses.
pub async fn check_remote_host(remote: &LlmRemote) -> Result<()> {
    if !remote.needs_resolving() {
        return Ok(());
    }
    let resolved = tokio::net::lookup_host((remote.hostname.as_str(), remote.port))
        .await
        .map(|addrs| addrs.map(|a| a.ip()).collect::<Vec<_>>())
        .map_err(anyhow::Error::from);
    judge_addresses(remote, resolved)
}

/// `GET <base>/models` answers 200.
pub async fn models_answer(remote: &LlmRemote) -> bool {
    let path = format!("{}/models", remote.path);
    matches!(remote.request("GET", &path, &[], None, PROBE_TIMEOUT).await, Ok(r) if r.status == 200)
}

/// The host check, then whether `<base>/models` answers.
pub async fn probe_remote(remote: &LlmRemote) -> Result<bool> {
    check_remote_host(remote).await?;
    Ok(models_answer(remote).await)
}

pub fn not_answering(remote: &LlmRemote) -> String {
    format!("the LLM server at {} (GMAX_LLM_URL) is not answering", remote.host)
}

/// `remoteReady`: what `llm-start` answers for a remote server, checked in
/// this process. Starts nothing.
pub async fn remote_ready(config: &LlmConfig, enabled: bool) -> Result<(), String> {
    let Some(remote) = &config.remote else { return Err("GMAX_LLM_URL is not set".into()) };
    if !enabled {
        return Err("LLM is disabled. Run `gmax llm on` to enable.".into());
    }
    match probe_remote(remote).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(not_answering(remote)),
        Err(e) => Err(e.to_string()),
    }
}

/// `llmUrlSet()`: `GMAX_LLM_URL` set and not empty, not yet validated.
pub fn llm_url_set() -> bool {
    std::env::var_os("GMAX_LLM_URL").is_some_and(|v| !v.is_empty())
}

/// `checkRemoteLlm()`: `None` when `GMAX_LLM_URL` is unset in this process,
/// else the remote check made here, so the daemon never starts a server.
pub fn check_remote_llm() -> Option<Result<(), String>> {
    if !llm_url_set() {
        return None;
    }
    let global = crate::generation::config::read_global_config(&crate::cli::home::global_root());
    let enabled = global.get("llmEnabled") == Some(&serde_json::Value::Bool(true));
    let config = match super::config::get_llm_config() {
        Ok(c) => c,
        Err(e) => return Some(Err(e.to_string())),
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return Some(Err(e.to_string())),
    };
    Some(rt.block_on(remote_ready(&config, enabled)))
}

/// `daemonLacksUrl()`: `review --background` with `GMAX_LLM_URL` set here
/// but not in the daemon.
pub fn daemon_lacks_url() -> &'static str {
    "GMAX_LLM_URL is set here but not in the running daemon's environment; restart the daemon with it set for background reviews"
}

/// `remoteStatusLine`.
pub fn remote_status_line(enabled: bool, host: &str, answering: bool) -> String {
    format!(
        "LLM: {} · remote ({host}) · {}",
        if enabled { "enabled" } else { "disabled" },
        if answering { "answering" } else { "not answering" }
    )
}

pub fn remote_stop_line(host: &str) -> String {
    format!("LLM server is remote ({host}); nothing local to stop")
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: &[&str] = &[
        "http://127.0.0.1:11434/v1",
        "http://10.0.0.5:11434/v1",
        "http://172.16.0.1/v1",
        "http://172.31.255.255/v1",
        "http://192.168.1.18:11434/v1",
        "http://100.64.0.1:11434/v1",
        "http://100.127.255.255/v1",
        "http://[::1]:11434/v1",
        "http://[fd00::1]:11434/v1",
        "http://[fe80::1]/v1",
        "http://[::ffff:10.0.0.1]/v1",
        "http://10.1/v1",
    ];
    const PUBLIC: &[&str] = &[
        "http://8.8.8.8/v1",
        "http://0.0.0.0/v1",
        "http://[::]/v1",
        "http://172.15.0.1/v1",
        "http://172.32.0.1/v1",
        "http://100.63.255.255/v1",
        "http://100.128.0.1/v1",
        "http://[fec0::1]/v1",
        "http://[2001:4860::8888]/v1",
        "http://[::ffff:8.8.8.8]/v1",
    ];

    #[test]
    fn accepts_each_private_range() {
        for url in PRIVATE {
            assert!(parse_llm_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn refuses_public_and_wildcard_addresses_naming_the_setting() {
        for url in PUBLIC {
            let e = parse_llm_url(url).unwrap_err().to_string();
            assert!(e.starts_with("GMAX_LLM_URL must point at a private network"), "{url}: {e}");
        }
        assert_eq!(
            parse_llm_url("http://[::ffff:8.8.8.8]/v1").unwrap_err().to_string(),
            "GMAX_LLM_URL must point at a private network (loopback, 10/8, 172.16/12, 192.168/16, 100.64/10, *.ts.net, fc00::/7, fe80::/10): [::ffff:808:808] is not"
        );
    }

    #[test]
    fn refuses_another_scheme_a_user_and_text_that_is_not_a_url() {
        assert!(parse_llm_url("ftp://10.0.0.5/v1").unwrap_err().to_string().contains("http:// or https:// URL"));
        assert!(parse_llm_url("http://key@10.0.0.5/v1").unwrap_err().to_string().contains("no user"));
        assert!(parse_llm_url("https://key@10.0.0.5/v1").unwrap_err().to_string().contains("no user"));
        assert!(parse_llm_url("server:11434").is_err());
    }

    #[test]
    fn takes_https_on_a_private_host_on_port_443_unless_named() {
        let r = parse_llm_url("https://server.example.ts.net/v1/").unwrap();
        assert_eq!(r.base, "https://server.example.ts.net/v1");
        assert_eq!((r.host.as_str(), r.port, r.path.as_str(), r.tls), ("server.example.ts.net", 443, "/v1", true));
        assert_eq!(parse_llm_url("https://10.0.0.5:8443/v1").unwrap().port, 8443);
        let r = parse_llm_url("http://10.0.0.5/v1").unwrap();
        assert_eq!((r.port, r.tls), (80, false));
        assert!(parse_llm_url("https://8.8.8.8/v1").unwrap_err().to_string().starts_with("GMAX_LLM_URL must point at a private network"));
    }

    #[test]
    fn parses_the_base_host_and_path() {
        let r = parse_llm_url("http://server.example.ts.net:11434/v1/").unwrap();
        assert_eq!(r.base, "http://server.example.ts.net:11434/v1");
        assert_eq!((r.host.as_str(), r.port, r.path.as_str()), ("server.example.ts.net:11434", 11434, "/v1"));
        assert_eq!(r.address(), "server.example.ts.net:11434");
        let r = parse_llm_url("http://[fd00::1]/v1").unwrap();
        assert_eq!((r.host.as_str(), r.address().as_str()), ("[fd00::1]", "[fd00::1]:80"));
        assert_eq!(parse_llm_url("http://10.1/v1").unwrap().hostname, "10.0.0.1");
    }

    #[test]
    fn takes_ts_net_and_localhost_without_resolving() {
        for url in ["http://server.example.ts.net:11434/v1", "http://server.example.ts.net.:11434/v1", "http://localhost:11434/v1"] {
            assert!(!parse_llm_url(url).unwrap().needs_resolving(), "{url}");
        }
        assert!(parse_llm_url("http://server.lan:11434/v1").unwrap().needs_resolving());
    }

    #[test]
    fn needs_every_resolved_address_private() {
        let r = parse_llm_url("http://server.lan:11434/v1").unwrap();
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert!(judge_addresses(&r, Ok(vec![ip("192.168.1.18"), ip("fd00::2")])).is_ok());
        let e = judge_addresses(&r, Ok(vec![ip("10.0.0.1"), ip("93.184.216.34")])).unwrap_err().to_string();
        assert!(e.ends_with("server.lan resolves to 93.184.216.34"), "{e}");
        let e = judge_addresses(&r, Err(anyhow!("ENOTFOUND"))).unwrap_err().to_string();
        assert_eq!(e, "GMAX_LLM_URL host server.lan does not resolve");
    }

    #[test]
    fn checks_mapped_ipv6_by_the_ipv4_part() {
        assert!(is_private_address("::ffff:192.168.0.1".parse().unwrap()));
        assert!(!is_private_address("::ffff:1.1.1.1".parse().unwrap()));
    }

    #[test]
    fn words_the_status_lines() {
        assert_eq!(
            remote_status_line(true, "server.example.ts.net:11434", true),
            "LLM: enabled · remote (server.example.ts.net:11434) · answering"
        );
        assert_eq!(remote_status_line(false, "10.0.0.5:11434", false), "LLM: disabled · remote (10.0.0.5:11434) · not answering");
        assert_eq!(remote_stop_line("10.0.0.5:11434"), "LLM server is remote (10.0.0.5:11434); nothing local to stop");
    }
}
