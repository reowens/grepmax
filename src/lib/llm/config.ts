import { isIP } from "node:net";
import { type LlmRemote, parseLlmUrl } from "./remote";

export interface LlmConfig {
  model: string;
  binary: string;
  host: string;
  port: number;
  ctxSize: number;
  ngl: number;
  maxTokens: number;
  idleTimeoutMin: number;
  startupWaitSec: number;
  /**
   * llama-server `--reasoning-format`. Defaults to "deepseek": extracts thoughts
   * into `message.reasoning_content` so tool calls are parsed into structured
   * `tool_calls` instead of leaking into `content` — required for the `investigate`
   * agentic loop with Qwen-XML models (e.g. Qwen3.5-35B-A3B). Set
   * GMAX_LLM_REASONING_FORMAT="" to omit the flag, or e.g. "none" to override.
   */
  reasoningFormat?: string;
  /** GMAX_LLM_URL: a server gmax uses and never starts, stops or adopts. */
  remote?: LlmRemote;
}

const DEFAULT_MODEL =
  "/Volumes/External/models/huggingface/hub/models--unsloth--Qwen3.5-35B-A3B-GGUF/Qwen3.5-35B-A3B-Q4_K_M.gguf";

function envInt(key: string, fallback: number): number {
  const v = process.env[key];
  if (!v) return fallback;
  const n = Number.parseInt(v, 10);
  return Number.isFinite(n) && n > 0 ? n : fallback;
}

export function getLlmConfig(): LlmConfig {
  const requestedHost = process.env.GMAX_LLM_HOST ?? "127.0.0.1";
  const host = requestedHost === "localhost" ? "127.0.0.1" : requestedHost;
  if (!(host === "::1" || (isIP(host) === 4 && host.startsWith("127.")))) {
    throw new Error(
      "gmax is local-only: GMAX_LLM_HOST must be a loopback address",
    );
  }
  const url = process.env.GMAX_LLM_URL;
  const remote = url ? parseLlmUrl(url) : undefined;
  if (remote && !process.env.GMAX_LLM_MODEL) {
    throw new Error(
      "GMAX_LLM_URL needs GMAX_LLM_MODEL, the model name the server lists",
    );
  }
  return {
    model: process.env.GMAX_LLM_MODEL ?? DEFAULT_MODEL,
    binary: process.env.GMAX_LLM_BINARY ?? "llama-server",
    host,
    port: envInt("GMAX_LLM_PORT", 8079),
    ctxSize: envInt("GMAX_LLM_CTX_SIZE", 16384),
    ngl: envInt("GMAX_LLM_NGL", 99),
    maxTokens: envInt("GMAX_LLM_MAX_TOKENS", 8192),
    idleTimeoutMin: envInt("GMAX_LLM_IDLE_TIMEOUT", 30),
    startupWaitSec: envInt("GMAX_LLM_STARTUP_WAIT", 60),
    reasoningFormat: process.env.GMAX_LLM_REASONING_FORMAT ?? "deepseek",
    ...(remote ? { remote } : {}),
  };
}
