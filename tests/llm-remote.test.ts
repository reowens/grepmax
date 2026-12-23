import * as childProcess from "node:child_process";
import * as http from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it, vi } from "vitest";
import { getLlmConfig } from "../src/lib/llm/config";
import {
  checkRemoteHost,
  isPrivateAddress,
  llmBaseUrl,
  llmModelName,
  parseLlmUrl,
  remoteReady,
  remoteStatusLine,
} from "../src/lib/llm/remote";
import { LlmServer } from "../src/lib/llm/server";

vi.mock("../src/lib/index/index-config", async (original) => ({
  ...(await original<typeof import("../src/lib/index/index-config")>()),
  readGlobalConfig: vi.fn(() => ({ llmEnabled: true })),
}));
vi.mock("node:child_process", async (original) => ({
  ...(await original<typeof import("node:child_process")>()),
  spawn: vi.fn(),
  execSync: vi.fn(),
}));

afterEach(() => {
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

const PRIVATE = [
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
const PUBLIC = [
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

describe("GMAX_LLM_URL host check", () => {
  it("accepts each private range", () => {
    for (const url of PRIVATE) expect(() => parseLlmUrl(url)).not.toThrow();
  });

  it("refuses public and wildcard addresses, naming the setting", () => {
    for (const url of PUBLIC) {
      expect(() => parseLlmUrl(url)).toThrow(
        /^GMAX_LLM_URL must point at a private network/,
      );
    }
  });

  it("refuses another scheme, a user or password, and text that is not a URL", () => {
    expect(() => parseLlmUrl("ftp://10.0.0.5/v1")).toThrow(
      "http:// or https:// URL",
    );
    expect(() => parseLlmUrl("http://key@10.0.0.5/v1")).toThrow("no user");
    expect(() => parseLlmUrl("https://key@10.0.0.5/v1")).toThrow("no user");
    expect(() => parseLlmUrl("server:11434")).toThrow();
  });

  it("takes https on a private host, on port 443 unless named", () => {
    const remote = parseLlmUrl("https://server.example.ts.net/v1/");
    expect(remote).toMatchObject({
      base: "https://server.example.ts.net/v1",
      host: "server.example.ts.net",
      port: 443,
      path: "/v1",
      tls: true,
    });
    expect(parseLlmUrl("https://10.0.0.5:8443/v1").port).toBe(8443);
    expect(parseLlmUrl("http://10.0.0.5/v1")).toMatchObject({
      port: 80,
      tls: false,
    });
    expect(() => parseLlmUrl("https://8.8.8.8/v1")).toThrow(
      /^GMAX_LLM_URL must point at a private network/,
    );
  });

  it("takes *.ts.net and localhost without resolving them", async () => {
    const resolve = vi.fn(async () => ["8.8.8.8"]);
    for (const url of [
      "http://server.example.ts.net:11434/v1",
      "http://server.example.ts.net.:11434/v1",
      "http://localhost:11434/v1",
    ]) {
      await checkRemoteHost(parseLlmUrl(url), resolve);
    }
    expect(resolve).not.toHaveBeenCalled();
  });

  it("resolves any other name and needs every address private", async () => {
    const remote = parseLlmUrl("http://server.lan:11434/v1");
    await checkRemoteHost(remote, async () => ["192.168.1.18", "fd00::2"]);
    await expect(
      checkRemoteHost(remote, async () => ["10.0.0.1", "93.184.216.34"]),
    ).rejects.toThrow("server.lan resolves to 93.184.216.34");
    await expect(
      checkRemoteHost(remote, async () => {
        throw new Error("ENOTFOUND");
      }),
    ).rejects.toThrow("GMAX_LLM_URL host server.lan does not resolve");
  });

  it("checks mapped IPv6 addresses by their IPv4 part", () => {
    expect(isPrivateAddress("::ffff:192.168.0.1")).toBe(true);
    expect(isPrivateAddress("::ffff:1.1.1.1")).toBe(false);
  });
});

describe("GMAX_LLM_URL setting", () => {
  it("leaves the local server's settings as they were when unset", () => {
    const config = getLlmConfig();
    expect(config.remote).toBeUndefined();
    expect("remote" in config).toBe(false);
    expect(llmBaseUrl(config)).toBe("http://127.0.0.1:8079/v1");
    expect(llmModelName(config)).toBe("Qwen3.5-35B-A3B-Q4_K_M");
  });

  it("sends GMAX_LLM_MODEL as given to the URL's base", () => {
    vi.stubEnv("GMAX_LLM_URL", "http://server.example.ts.net:11434/v1/");
    vi.stubEnv("GMAX_LLM_MODEL", "gemma4:26b");
    const config = getLlmConfig();
    expect(llmBaseUrl(config)).toBe("http://server.example.ts.net:11434/v1");
    expect(llmModelName(config)).toBe("gemma4:26b");
    expect(config.remote?.host).toBe("server.example.ts.net:11434");
  });

  it("needs GMAX_LLM_MODEL with a URL", () => {
    vi.stubEnv("GMAX_LLM_URL", "http://10.0.0.5:11434/v1");
    expect(() => getLlmConfig()).toThrow("GMAX_LLM_URL needs GMAX_LLM_MODEL");
  });
});

function modelsServer(status: number): Promise<http.Server> {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      res.writeHead(req.url === "/v1/models" ? status : 404, {
        "Content-Type": "application/json",
      });
      res.end('{"object":"list","data":[{"id":"other"},{"id":"gemma4:26b"}]}');
    });
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

async function remoteServer(status: number) {
  const listener = await modelsServer(status);
  const { port } = listener.address() as AddressInfo;
  vi.stubEnv("GMAX_LLM_URL", `http://127.0.0.1:${port}/v1`);
  vi.stubEnv("GMAX_LLM_MODEL", "gemma4:26b");
  return { listener, server: new LlmServer(), host: `127.0.0.1:${port}` };
}

describe("LlmServer with GMAX_LLM_URL", () => {
  it("checks the remote server instead of starting one", async () => {
    const { listener, server, host } = await remoteServer(200);
    try {
      await server.start();
      await server.ensure();
      expect(childProcess.spawn).not.toHaveBeenCalled();
      expect(await server.remoteStatus()).toEqual({
        running: true,
        remote: true,
        host,
        model: "gemma4:26b",
      });
    } finally {
      listener.close();
    }
  });

  it("refuses to start when the remote server does not answer", async () => {
    const { listener, server, host } = await remoteServer(503);
    try {
      await expect(server.start()).rejects.toThrow(
        `the LLM server at ${host} (GMAX_LLM_URL) is not answering`,
      );
      expect(childProcess.spawn).not.toHaveBeenCalled();
      expect((await server.remoteStatus()).running).toBe(false);
    } finally {
      listener.close();
    }
  });

  it("stops nothing local", async () => {
    const { listener, server } = await remoteServer(200);
    const kill = vi.spyOn(process, "kill");
    try {
      await server.stop();
      expect(kill).not.toHaveBeenCalled();
    } finally {
      listener.close();
    }
  });

  it("answers llm-start's check from the client process", async () => {
    const { listener } = await remoteServer(200);
    try {
      expect(await remoteReady(getLlmConfig())).toEqual({ ok: true });
    } finally {
      listener.close();
    }
  });
});

it("words the remote status line", () => {
  expect(remoteStatusLine(true, "server.example.ts.net:11434", true)).toBe(
    "LLM: enabled · remote (server.example.ts.net:11434) · answering",
  );
  expect(remoteStatusLine(false, "10.0.0.5:11434", false)).toBe(
    "LLM: disabled · remote (10.0.0.5:11434) · not answering",
  );
});
