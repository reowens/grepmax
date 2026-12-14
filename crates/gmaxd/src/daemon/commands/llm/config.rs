//! `getLlmConfig` (`src/lib/llm/config.ts`): the local model server's
//! settings from `GMAX_LLM_*`, loopback only, or `GMAX_LLM_URL`'s server on
//! a private network.

use super::js;
use super::remote::{LlmRemote, parse_llm_url};
use anyhow::{Result, bail};

const DEFAULT_MODEL: &str =
    "/Volumes/External/models/huggingface/hub/models--unsloth--Qwen3.5-35B-A3B-GGUF/Qwen3.5-35B-A3B-Q4_K_M.gguf";

#[derive(Clone, Debug, PartialEq)]
pub struct LlmConfig {
    pub model: String,
    pub binary: String,
    pub host: String,
    pub port: f64,
    pub ctx_size: f64,
    pub ngl: f64,
    pub max_tokens: f64,
    pub idle_timeout_min: f64,
    pub startup_wait_sec: f64,
    /// `--reasoning-format`; empty leaves the flag out.
    pub reasoning_format: String,
    /// `GMAX_LLM_URL`: a server gmax uses and never starts, stops or adopts.
    pub remote: Option<LlmRemote>,
}

/// `envInt`: a positive `Number.parseInt` of the variable, else the fallback.
fn env_int(get: &dyn Fn(&str) -> Option<String>, key: &str, fallback: f64) -> f64 {
    match get(key).filter(|v| !v.is_empty()) {
        None => fallback,
        Some(v) => {
            let n = js::parse_int(&v);
            if n.is_finite() && n > 0.0 { n } else { fallback }
        }
    }
}

/// `isIP(host) === 4`: 4 decimal parts of 0 to 255 without leading zeros.
fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 3
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

pub fn get_llm_config() -> Result<LlmConfig> {
    from_env(&|k| std::env::var(k).ok())
}

pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Result<LlmConfig> {
    let requested = get("GMAX_LLM_HOST").unwrap_or_else(|| "127.0.0.1".into());
    let host = if requested == "localhost" { "127.0.0.1".to_string() } else { requested };
    if !(host == "::1" || (is_ipv4(&host) && host.starts_with("127."))) {
        bail!("gmax is local-only: GMAX_LLM_HOST must be a loopback address");
    }
    let remote = get("GMAX_LLM_URL").filter(|u| !u.is_empty()).map(|u| parse_llm_url(&u)).transpose()?;
    if remote.is_some() && get("GMAX_LLM_MODEL").is_none_or(|m| m.is_empty()) {
        bail!("GMAX_LLM_URL needs GMAX_LLM_MODEL, the model name the server lists");
    }
    Ok(LlmConfig {
        model: get("GMAX_LLM_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into()),
        binary: get("GMAX_LLM_BINARY").unwrap_or_else(|| "llama-server".into()),
        host,
        port: env_int(get, "GMAX_LLM_PORT", 8079.0),
        ctx_size: env_int(get, "GMAX_LLM_CTX_SIZE", 16384.0),
        ngl: env_int(get, "GMAX_LLM_NGL", 99.0),
        max_tokens: env_int(get, "GMAX_LLM_MAX_TOKENS", 8192.0),
        idle_timeout_min: env_int(get, "GMAX_LLM_IDLE_TIMEOUT", 30.0),
        startup_wait_sec: env_int(get, "GMAX_LLM_STARTUP_WAIT", 60.0),
        reasoning_format: get("GMAX_LLM_REASONING_FORMAT").unwrap_or_else(|| "deepseek".into()),
        remote,
    })
}

impl LlmConfig {
    /// The `host:port` an HTTP request connects to.
    pub fn address(&self) -> String {
        if let Some(remote) = &self.remote {
            return remote.address();
        }
        let port = js::number_string(self.port);
        if self.host.contains(':') { format!("[{}]:{port}", self.host) } else { format!("{}:{port}", self.host) }
    }

    /// `llmModelName`: the name requests carry, as given for a remote
    /// server, else `path.basename(model, path.extname(model))`.
    pub fn model_name(&self) -> String {
        if self.remote.is_some() {
            return self.model.clone();
        }
        js::basename_without(&self.model, js::extname(&self.model))
    }

    /// The path `/models` and `/chat/completions` extend: `/v1` locally.
    pub fn base_path(&self) -> &str {
        self.remote.as_ref().map_or("/v1", |r| r.path.as_str())
    }

    /// `if (config.remote) await checkRemoteHost(config.remote)`.
    pub async fn check_remote(&self) -> Result<()> {
        match &self.remote {
            Some(remote) => super::remote::check_remote_host(remote).await,
            None => Ok(()),
        }
    }
}
