import { lookup } from "node:dns/promises";
import * as http from "node:http";
import * as https from "node:https";
import { BlockList, isIP } from "node:net";
import * as path from "node:path";
import { readGlobalConfig } from "../index/index-config";
import type { LlmConfig } from "./config";

/**
 * GMAX_LLM_URL: an OpenAI-style chat server gmax uses instead of starting a
 * local llama-server. Private networks only, http or https, no key.
 */
export interface LlmRemote {
  /** The base requests extend, e.g. `http://studio.example.ts.net:11434/v1`. */
  base: string;
  /** `hostname` without IPv6 brackets. */
  hostname: string;
  /** `host:port` as the URL names it, for status lines. */
  host: string;
  port: number;
  /** The base's path without a trailing slash, e.g. `/v1`. */
  path: string;
  /** The URL is https. */
  tls: boolean;
}

const PRIVATE_RANGES =
  "loopback, 10/8, 172.16/12, 192.168/16, 100.64/10, *.ts.net, fc00::/7, fe80::/10";
const PROBE_TIMEOUT_MS = 2000;

const privateNets = new BlockList();
privateNets.addSubnet("127.0.0.0", 8, "ipv4");
privateNets.addSubnet("10.0.0.0", 8, "ipv4");
privateNets.addSubnet("172.16.0.0", 12, "ipv4");
privateNets.addSubnet("192.168.0.0", 16, "ipv4");
privateNets.addSubnet("100.64.0.0", 10, "ipv4");
privateNets.addAddress("::1", "ipv6");
privateNets.addSubnet("fc00::", 7, "ipv6");
privateNets.addSubnet("fe80::", 10, "ipv6");

/** An IP address on loopback, a private range, the tailnet, ULA or link-local. */
export function isPrivateAddress(address: string): boolean {
  const family = isIP(address);
  if (family === 0) return false;
  return privateNets.check(address, family === 4 ? "ipv4" : "ipv6");
}

function notPrivate(what: string): Error {
  return new Error(
    `GMAX_LLM_URL must point at a private network (${PRIVATE_RANGES}): ${what}`,
  );
}

/** A name gmax takes without resolving it. */
function trustedName(hostname: string): boolean {
  const name = hostname.replace(/\.$/, "");
  return name === "localhost" || name.endsWith(".ts.net");
}

/**
 * Parses GMAX_LLM_URL. An IP host must be private here; any other name is
 * resolved before each use ({@link checkRemoteHost}).
 */
export function parseLlmUrl(value: string): LlmRemote {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new Error(`GMAX_LLM_URL is not a URL: "${value}"`);
  }
  const tls = url.protocol === "https:";
  if ((url.protocol !== "http:" && !tls) || url.username || url.password) {
    throw new Error(
      `GMAX_LLM_URL must be an http:// or https:// URL with no user or password: "${value}"`,
    );
  }
  const hostname = url.hostname.replace(/^\[|\]$/g, "");
  if (isIP(hostname) !== 0 && !isPrivateAddress(hostname)) {
    throw notPrivate(`${url.hostname} is not`);
  }
  const path = url.pathname.replace(/\/+$/, "");
  return {
    base: `${url.origin}${path}`,
    hostname,
    host: url.host,
    port: url.port ? Number(url.port) : tls ? 443 : 80,
    path,
    tls,
  };
}

export type Resolve = (hostname: string) => Promise<string[]>;

const resolveAll: Resolve = async (hostname) =>
  (await lookup(hostname, { all: true })).map((a) => a.address);

/** A name that is not an IP, `localhost` or `*.ts.net` must resolve only to private addresses. */
export async function checkRemoteHost(
  remote: LlmRemote,
  resolve: Resolve = resolveAll,
): Promise<void> {
  if (isIP(remote.hostname) !== 0 || trustedName(remote.hostname)) return;
  let addresses: string[];
  try {
    addresses = await resolve(remote.hostname);
  } catch {
    throw new Error(`GMAX_LLM_URL host ${remote.hostname} does not resolve`);
  }
  if (addresses.length === 0) {
    throw new Error(`GMAX_LLM_URL host ${remote.hostname} does not resolve`);
  }
  const outside = addresses.find((a) => !isPrivateAddress(a));
  if (outside) throw notPrivate(`${remote.hostname} resolves to ${outside}`);
}

/** `GET <base>/models` answers 200. */
export function modelsAnswer(remote: LlmRemote): Promise<boolean> {
  return new Promise((resolve) => {
    const req = (remote.tls ? https : http).get(
      {
        hostname: remote.hostname,
        port: remote.port,
        path: `${remote.path}/models`,
        timeout: PROBE_TIMEOUT_MS,
      },
      (res) => {
        res.resume();
        resolve(res.statusCode === 200);
      },
    );
    req.on("error", () => resolve(false));
    req.on("timeout", () => {
      req.destroy();
      resolve(false);
    });
  });
}

/** The host check, then whether `<base>/models` answers. */
export async function probeRemote(
  remote: LlmRemote,
  resolve?: Resolve,
): Promise<boolean> {
  await checkRemoteHost(remote, resolve);
  return modelsAnswer(remote);
}

export function notAnswering(remote: LlmRemote): string {
  return `the LLM server at ${remote.host} (GMAX_LLM_URL) is not answering`;
}

/**
 * What `llm-start` answers for a remote server, checked in this process:
 * the LLM must be on and the server must answer. Starts nothing.
 */
export async function remoteReady(
  config: LlmConfig,
  resolve?: Resolve,
): Promise<{ ok: true } | { ok: false; error: string }> {
  const remote = config.remote;
  if (!remote) return { ok: false, error: "GMAX_LLM_URL is not set" };
  if (readGlobalConfig().llmEnabled !== true) {
    return {
      ok: false,
      error: "LLM is disabled. Run `gmax llm on` to enable.",
    };
  }
  try {
    if (await probeRemote(remote, resolve)) return { ok: true };
    return { ok: false, error: notAnswering(remote) };
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

/** True when this process has GMAX_LLM_URL set, read without validating it. */
export function llmUrlSet(): boolean {
  return Boolean(process.env.GMAX_LLM_URL);
}

/** The status line for a remote server. */
export function remoteStatusLine(
  enabled: boolean,
  host: string,
  answering: boolean,
): string {
  return `LLM: ${enabled ? "enabled" : "disabled"} · remote (${host}) · ${answering ? "answering" : "not answering"}`;
}

/** The base URL the chat client uses. */
export function llmBaseUrl(config: LlmConfig): string {
  return config.remote
    ? config.remote.base
    : `http://${config.host}:${config.port}/v1`;
}

/** The model name requests carry: as given for a remote server, else the .gguf file's name. */
export function llmModelName(config: LlmConfig): string {
  return config.remote
    ? config.model
    : path.basename(config.model, path.extname(config.model));
}

/**
 * For commands that would send `llm-start`: `null` when GMAX_LLM_URL is unset
 * in this process, else the remote check made here, so the daemon is never
 * asked to start a local server.
 */
export async function checkRemoteLlm(): Promise<
  { ok: true } | { ok: false; error: string } | null
> {
  if (!llmUrlSet()) return null;
  const { getLlmConfig } = await import("./config");
  let config: LlmConfig;
  try {
    config = getLlmConfig();
  } catch (err) {
    return {
      ok: false,
      error: err instanceof Error ? err.message : String(err),
    };
  }
  return remoteReady(config);
}

/** `review --background` with GMAX_LLM_URL set here but not in the daemon. */
export function daemonLacksUrl(): string {
  return "GMAX_LLM_URL is set here but not in the running daemon's environment; restart the daemon with it set for background reviews";
}
