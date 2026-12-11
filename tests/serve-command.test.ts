import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  SERVE_CHILD_ENV,
  serve,
  serveIdleTimeoutMs,
  shouldBackground,
} from "../src/commands/serve";

const registryModulePath = "../src/lib/utils/server-registry";

async function loadRegistry(tempHome: string) {
  const config = await import("../src/config");
  const globalRoot = path.join(tempHome, ".gmax");
  (config.PATHS as any).globalRoot = globalRoot;
  (config.PATHS as any).models = path.join(globalRoot, "models");
  (config.PATHS as any).grammars = path.join(globalRoot, "grammars");
  // Ensure fresh module load to pick up updated PATHS
  return import(`${registryModulePath}?t=${Date.now()}`);
}

describe("Server Registry", () => {
  let tempHome: string;

  beforeEach(async () => {
    tempHome = await fs.mkdtemp(path.join(os.tmpdir(), "gmax-registry-test-"));
    process.env.HOME = tempHome;
  });

  afterEach(async () => {
    try {
      await fs.rm(tempHome, { recursive: true, force: true });
    } catch {
      // ignore cleanup errors
    }
  });

  it("registerServer adds entry to registry", async () => {
    const { registerServer, listServers, isProcessRunning } =
      await loadRegistry(tempHome);

    await registerServer({
      pid: process.pid,
      port: 4444,
      projectRoot: "/test/project1",
      startTime: Date.now(),
    });

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(1);
    expect(servers[0].pid).toBe(process.pid);
    expect(servers[0].port).toBe(4444);
    expect(servers[0].projectRoot).toBe("/test/project1");
    expect(isProcessRunning(process.pid)).toBe(true);
  });

  it("registerServer replaces existing entry for same projectRoot", async () => {
    const { registerServer, listServers } = await loadRegistry(tempHome);

    await registerServer({
      pid: process.pid,
      port: 4444,
      projectRoot: "/test/project1",
      startTime: Date.now(),
    });

    await registerServer({
      pid: process.pid,
      port: 5555,
      projectRoot: "/test/project1",
      startTime: Date.now(),
    });

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(1);
    expect(servers[0].port).toBe(5555);
    expect(servers[0].projectRoot).toBe("/test/project1");
  });

  it("unregisterServer removes entry from registry", async () => {
    const { registerServer, unregisterServer, listServers } =
      await loadRegistry(tempHome);

    await registerServer({
      pid: process.pid,
      port: 4444,
      projectRoot: "/test/project1",
      startTime: Date.now(),
    });

    await registerServer({
      pid: process.pid,
      port: 5555,
      projectRoot: "/test/project2",
      startTime: Date.now(),
    });

    await unregisterServer(process.pid);

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(0);
  });

  it("listAllServers returns all registered servers", async () => {
    const { registerServer, listServers } = await loadRegistry(tempHome);

    await registerServer({
      pid: process.pid,
      port: 4444,
      projectRoot: "/project1",
      startTime: Date.now(),
    });
    await registerServer({
      pid: process.pid,
      port: 4445,
      projectRoot: "/project2",
      startTime: Date.now(),
    });
    await registerServer({
      pid: process.pid,
      port: 4446,
      projectRoot: "/project3",
      startTime: Date.now(),
    });

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(3);
  });

  it("clearAllServers empties the registry", async () => {
    const { registerServer, listServers, unregisterServer } =
      await loadRegistry(tempHome);

    await registerServer({
      pid: process.pid,
      port: 4444,
      projectRoot: "/project1",
      startTime: Date.now(),
    });
    await registerServer({
      pid: process.pid,
      port: 4445,
      projectRoot: "/project2",
      startTime: Date.now(),
    });

    const serversBefore = await listServers();
    for (const server of serversBefore) {
      unregisterServer(server.pid);
    }

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(0);
  });

  it("listAllServers returns empty array when registry does not exist", async () => {
    const { listServers } = await loadRegistry(tempHome);

    const servers = await listServers();
    expect(Array.isArray(servers)).toBe(true);
    expect(servers.length).toBe(0);
  });
});

describe("isProcessRunning", () => {
  it("returns true for current process", async () => {
    const { isProcessRunning } = await import(registryModulePath);

    expect(isProcessRunning(process.pid)).toBe(true);
  });

  it("returns false for non-existent process", async () => {
    const { isProcessRunning } = await import(registryModulePath);

    // Use a very high PID that's unlikely to exist
    expect(isProcessRunning(999999999)).toBe(false);
  });
});

describe("serve options", () => {
  // The real action starts a server; this one records what commander parsed.
  function parsed(argv: string[]): Record<string, unknown> {
    let seen: Record<string, unknown> = {};
    serve.action(function (this: typeof serve) {
      seen = this.opts();
    });
    serve.parse(argv, { from: "user" });
    return seen;
  }

  it("arms the idle timeout by default and --no-idle-timeout turns it off", () => {
    expect(parsed([]).idleTimeout).toBe(true);
    expect(parsed(["--no-idle-timeout"]).idleTimeout).toBe(false);
  });

  it("reads -b inside a short-flag group", () => {
    expect(parsed(["-bp", "5000"])).toMatchObject({
      background: true,
      port: "5000",
    });
    expect(parsed(["-bp5000"])).toMatchObject({
      background: true,
      port: "5000",
    });
  });

  it("never backgrounds the background child", () => {
    expect(shouldBackground(true, {})).toBe(true);
    expect(shouldBackground(false, {})).toBe(false);
    expect(shouldBackground(true, { [SERVE_CHILD_ENV]: "1" })).toBe(false);
    expect(shouldBackground(true, { [SERVE_CHILD_ENV]: "" })).toBe(true);
    expect(shouldBackground(true, { GMAX_BACKGROUND: "true" })).toBe(true);
  });

  it("reads GMAX_SERVE_IDLE_TIMEOUT_MS, else 30 minutes", () => {
    const at = (v?: string) =>
      serveIdleTimeoutMs(
        v === undefined ? {} : { GMAX_SERVE_IDLE_TIMEOUT_MS: v },
      );
    expect(at()).toBe(30 * 60 * 1000);
    expect(at("500")).toBe(500);
    expect(at("999999999")).toBe(999_999_999);
    for (const bad of [
      "",
      "0",
      "-5",
      "05",
      "1.5",
      " 500",
      "5e2",
      "1000000000",
      "+5",
    ]) {
      expect(at(bad)).toBe(30 * 60 * 1000);
    }
  });
});
