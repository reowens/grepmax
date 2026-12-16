import { execFileSync } from "node:child_process";
import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import * as vm from "node:vm";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WatchLeases } from "../src/lib/daemon/watch-leases";

type Input = {
  session_id?: string;
  cwd?: string;
  old_cwd?: string;
  new_cwd?: string;
};
type Response = {
  ok?: boolean;
  error?: string;
  capabilities?: { watchLeases?: number };
};
type Reply = Response | string;
type LeaseApi = {
  ensureSessionLease: (
    input: Input,
    cwd: string,
    options?: { allowStart?: boolean },
  ) => Promise<boolean>;
  acquireSessionLease: (input: Input, cwd: string) => Promise<boolean>;
  releaseSessionLeases: (input: Input, cwd: string) => Promise<boolean>;
  registeredRootFor: (cwd: string) => string | null;
};
const hooksDir = path.resolve("plugins/grepmax/hooks");
const live: Response = { ok: true, capabilities: { watchLeases: 1 } };

function helper(
  options: {
    disabled?: "env" | "file" | "safety" | "unknown";
    protectedStore?: boolean;
    replies?: Reply[];
    failSpawn?: boolean;
    watch?: (cmd: Record<string, unknown>) => void;
  } = {},
) {
  const commands: Record<string, unknown>[] = [];
  const spawns: { args: string[]; cwd: string }[] = [];
  const replies = [...(options.replies ?? [live])];
  let last: Reply = live;
  let connections = 0;
  const exports = {};
  const context = {
    module: { exports },
    process: {
      env: options.disabled === "env" ? { GMAX_NO_AUTOSTART: "1" } : {},
    },
    Date,
    setTimeout,
    clearTimeout,
    require(name: string) {
      if (name === "./store-policy") return { ordinaryStore: () => !options.protectedStore };
      if (name === "node:fs")
        return {
          lstatSync: (file: string) => {
            if (options.disabled === "unknown")
              throw Object.assign(Error("denied"), { code: "EACCES" });
            if (
              options.disabled === "file" &&
              file.endsWith("autostart-disabled")
            )
              return {};
            if (
              options.disabled === "safety" &&
              file.endsWith("safety-stop.json")
            )
              return {};
            throw Object.assign(Error("absent"), { code: "ENOENT" });
          },
          readFileSync: () =>
            JSON.stringify([{ root: "/project" }, { root: "/project/nested" }]),
        };
      if (name === "node:path") return path;
      if (name === "node:os") return { homedir: () => "/synthetic" };
      if (name === "node:child_process")
        return {
          spawn: (
            _command: string,
            args: string[],
            opts: { cwd: string; env: Record<string, string> },
          ) => {
            expect(opts.env.GMAX_DAEMON_START_ONLY).toBe("1");
            spawns.push({ args, cwd: opts.cwd });
            const child = Object.assign(new EventEmitter(), { unref: vi.fn() });
            queueMicrotask(() =>
              child.emit(
                options.failSpawn ? "error" : "spawn",
                options.failSpawn ? Error("missing executable") : undefined,
              ),
            );
            return child;
          },
        };
      if (name === "node:net")
        return {
          connect: () => {
            connections++;
            if (replies.length) last = replies.shift()!;
            const reply = last;
            const socket = Object.assign(new EventEmitter(), {
              destroy: vi.fn(),
              write: (line: string) => {
                const cmd = JSON.parse(line);
                commands.push(cmd);
                if (cmd.cmd === "watch") options.watch?.(cmd);
                queueMicrotask(() =>
                  socket.emit("data", `${JSON.stringify(reply)}\n`),
                );
              },
            });
            queueMicrotask(() => {
              if (reply === "timeout") return;
              if (typeof reply === "string")
                socket.emit("error", { code: reply });
              else socket.emit("connect");
            });
            return socket;
          },
        };
      throw Error(`unexpected require ${name}`);
    },
  };
  vm.runInNewContext(
    fs.readFileSync(path.join(hooksDir, "watch-lease.js"), "utf8"),
    context,
  );
  return {
    api: context.module.exports as LeaseApi,
    commands,
    spawns,
    connectionCount: () => connections,
  };
}
const input = { session_id: "one", cwd: "/project/src" };

afterEach(() => vi.useRealTimers());
describe("Claude hook singleton and session ownership", () => {
  it("skips protected stores before requests or daemon startup", async () => {
    const h = helper({ protectedStore: true });
    expect(await h.api.ensureSessionLease(input, input.cwd, { allowStart: true })).toBe(false);
    expect(h.connectionCount()).toBe(0);
    expect(h.spawns).toEqual([]);
  });

  it.each(["env", "file"] as const)(
    "honors %s quarantine before any IPC or spawn",
    async (disabled) => {
      const h = helper({ disabled });
      expect(
        await h.api.ensureSessionLease(input, input.cwd, { allowStart: true }),
      ).toBe(false);
      expect(h.connectionCount()).toBe(0);
      expect(h.spawns).toEqual([]);
    },
  );

  it.each([
    "EPERM",
    "EACCES",
    { ok: false, error: "daemon initializing" },
    { ok: false, error: "DAEMON_BUSY" },
    { ok: true },
  ])(
    "does not start beside a live, denied or incompatible socket: %j",
    async (reply) => {
      const h = helper({ replies: [reply] });
      expect(
        await h.api.ensureSessionLease(input, input.cwd, { allowStart: true }),
      ).toBe(false);
      expect(h.spawns).toEqual([]);
      expect(h.commands.every((cmd) => cmd.cmd === "ping")).toBe(true);
    },
  );

  it("does not spawn after a ping timeout", async () => {
    vi.useFakeTimers();
    const h = helper({ replies: ["timeout"] });
    const request = h.api.ensureSessionLease(input, input.cwd, {
      allowStart: true,
    });
    await vi.advanceTimersByTimeAsync(500);
    expect(await request).toBe(false);
    expect(h.spawns).toEqual([]);
  });

  it.each(["ENOENT", "ECONNREFUSED"])(
    "starts only one daemon after %s and leaves the lease to later activity",
    async (reply) => {
      const h = helper({ replies: [reply, live, { ok: true }] });
      expect(
        await h.api.ensureSessionLease(input, input.cwd, { allowStart: true }),
      ).toBe(false);
      expect(h.spawns).toEqual([
        { args: ["watch", "--daemon", "-b"], cwd: input.cwd },
      ]);
      expect(h.connectionCount()).toBe(1);
      expect(
        await h.api.ensureSessionLease(input, input.cwd, { allowStart: true }),
      ).toBe(true);
      expect(h.spawns).toHaveLength(1);
      expect(h.commands[h.commands.length - 1]).toMatchObject({
        cmd: "watch",
        root: "/project",
        holder: "session:one",
        ttlMs: 4 * 3600 * 1000,
      });
    },
  );

  it("does not fall back when daemon executable cannot start", async () => {
    const h = helper({ replies: ["ENOENT"], failSpawn: true });
    expect(
      await h.api.ensureSessionLease(input, input.cwd, { allowStart: true }),
    ).toBe(false);
    expect(h.spawns).toHaveLength(1);
  });

  it("bounds cold-start polling and leaves later activity to retry", async () => {
    vi.useFakeTimers();
    const h = helper({
      replies: ["ENOENT", { ok: false, error: "daemon initializing" }],
    });
    const request = h.api.ensureSessionLease(input, input.cwd, {
      allowStart: true,
    });
    await vi.advanceTimersByTimeAsync(2500);
    expect(await request).toBe(false);
    expect(h.spawns).toHaveLength(1);
    expect(h.commands.some((cmd) => cmd.cmd === "watch")).toBe(false);
  });

  it("reuses the most specific registered root and rejects prefix siblings", async () => {
    const h = helper();
    expect(h.api.registeredRootFor("/project/nested/src")).toBe(
      "/project/nested",
    );
    expect(h.api.registeredRootFor("/project-copy")).toBeNull();
    expect(
      await h.api.ensureSessionLease(input, "/project-copy", {
        allowStart: true,
      }),
    ).toBe(false);
    expect(h.connectionCount()).toBe(0);
    expect(await h.api.ensureSessionLease(input, "/project/nested/src")).toBe(
      true,
    );
    expect(h.commands[h.commands.length - 1]?.root).toBe("/project/nested");
    expect(h.spawns).toEqual([]);
  });

  it("renews a long session and releases only its own lease", async () => {
    let now = 0;
    const leases = new WatchLeases(null, { now: () => now });
    const h = helper({
      watch: (cmd) =>
        leases.acquire(String(cmd.root), {
          holder: String(cmd.holder),
          ttlMs: Number(cmd.ttlMs),
        }),
    });
    await h.api.ensureSessionLease(input, input.cwd);
    leases.acquire("/project", {
      holder: "session:two",
      ttlMs: 6 * 3600 * 1000,
    });
    now = 3.9 * 3600 * 1000;
    await h.api.ensureSessionLease(input, input.cwd);
    now = 4.1 * 3600 * 1000;
    expect(leases.list().map((lease) => lease.holder)).toContain("session:one");
    await h.api.releaseSessionLeases(input, input.cwd);
    expect(h.commands[h.commands.length - 1]).toMatchObject({
      cmd: "unwatch",
      root: "/project",
      holder: "session:one",
    });
    leases.release(
      "/project",
      String(h.commands[h.commands.length - 1]?.holder),
    );
    expect(leases.list().map((lease) => lease.holder)).toEqual(["session:two"]);
  });

  it("never sends an unscoped release to an older daemon", async () => {
    const h = helper({ replies: [{ ok: true }] });
    expect(await h.api.releaseSessionLeases(input, input.cwd)).toBe(false);
    expect(h.commands).toEqual([{ cmd: "ping" }]);
  });
});

async function entry(
  file: string,
  data: Input,
  noPerson = false,
  formatOptions: unknown[] = [],
) {
  const calls: unknown[][] = [];
  const helpers = {
    readHookInput: async () => data,
    registeredRootFor: (cwd: string) =>
      cwd.startsWith("/project/")
        ? "/project"
        : cwd.startsWith("/other/")
          ? "/other"
          : null,
    ensureSessionLease: async (...args: unknown[]) =>
      calls.push(["ensure", ...args]),
    releaseSessionLeases: async (...args: unknown[]) =>
      calls.push(["release", ...args]),
  };
  const context: Record<string, unknown> = {
    __dirname: hooksDir,
    process: { cwd: () => "/wrong", stdout: { write: vi.fn() } },
    require: (name: string) => {
      if (name === "./watch-lease") return helpers;
      if (name === "./repo-status")
        return {
          getRepoStatus: async () => ({ indexState: "indexed" }),
          formatRepoContext: (_status: unknown, options: unknown) => {
            formatOptions.push(options);
            return "synthetic repo context";
          },
          noPersonAt: () => noPerson,
        };
      if (name === "node:path") return path;
      if (name === "node:fs") return {};
      if (name === "node:child_process")
        return {
          execFileSync: () => {
            throw Error("not on PATH");
          },
        };
      throw Error("unavailable");
    },
  };
  vm.runInNewContext(
    fs
      .readFileSync(path.join(hooksDir, file), "utf8")
      .replace(/main\(\);\s*$/, "globalThis.done=main();"),
    context,
  );
  await context.done;
  return calls;
}

describe("Claude entrypoints and quoted installation paths", () => {
  it.each([
    ["start.js", { allowStart: true }],
    ["activity.js", { allowStart: true, throttle: true }],
  ])(
    "%s passes the session input cwd into shared safe startup",
    async (file, options) => {
      const calls = await entry(file, input);
      expect(calls).toEqual([["ensure", input, input.cwd, options]]);
    },
  );
  it("releases the previous registered project before acquiring the new one", async () => {
    const data = { ...input, old_cwd: "/project/src", new_cwd: "/other/src" };
    expect(await entry("cwd-changed.js", data)).toEqual([
      ["release", data, data.old_cwd],
      ["ensure", data, data.new_cwd, { allowStart: true }],
    ]);
  });
  it.each(["start.js", "cwd-changed.js"])(
    "%s passes whether a person is at the session to the repo text",
    async (file) => {
      for (const noPerson of [true, false]) {
        const formatOptions: unknown[] = [];
        await entry(file, input, noPerson, formatOptions);
        expect(formatOptions).toEqual([{ session: true, noPerson }]);
      }
    },
  );
  it("runs each installed hook as gmax hook <name>, from a path containing spaces, with no production gmax", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "gmax plugin path "));
    try {
      const bin = path.join(root, "bin");
      const calls = path.join(root, "calls.txt");
      fs.mkdirSync(bin);
      fs.writeFileSync(
        path.join(bin, "gmax"),
        `#!/bin/sh\nprintf '%s\\n' "$*" >> "${calls}"\n`,
        { mode: 0o755 },
      );
      const manifest = JSON.parse(
        fs.readFileSync("plugins/grepmax/hooks.json", "utf8"),
      );
      for (const event of Object.values(manifest.hooks) as {
        hooks: { command: string }[];
      }[][]) {
        for (const rule of event)
          for (const hook of rule.hooks) {
            execFileSync("/bin/sh", ["-c", hook.command], {
              cwd: root,
              input: JSON.stringify({ session_id: "synthetic", cwd: root }),
              timeout: 5000,
              env: {
                ...process.env,
                PATH: `${bin}:${process.env.PATH ?? ""}`,
                CLAUDE_PLUGIN_ROOT: root,
                GMAX_NO_AUTOSTART: "1",
              },
            });
          }
      }
      expect(fs.readFileSync(calls, "utf8").trim().split("\n")).toEqual([
        "hook start",
        "hook stop",
        "hook cwd-changed",
        "hook subagent-start",
        "hook pre-grep",
        "hook activity",
        "hook activity",
      ]);
      expect(manifest.hooks.PostToolUse[0].matcher).toBe("Bash");
      expect(manifest.hooks.UserPromptSubmit).toHaveLength(1);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

function repoContext(
  indexState: string,
  daemonState = "unobserved",
  cliHint: string | null = null,
  extra: Record<string, unknown> = {},
  options?: { subagent?: boolean; session?: boolean },
) {
  // Loading the formatter must not access metadata, sockets or the live home.
  const context = {
    module: {
      exports: {} as { formatRepoContext: (status: unknown) => string },
    },
    require: (name: string) => {
      if (name === "./store-policy") return {};
      if (name === "node:fs" || name === "node:net") return {};
      if (name === "node:os") return { homedir: () => "/synthetic" };
      if (name === "node:path") return path;
      throw Error(`unexpected status access: ${name}`);
    },
  };
  vm.runInNewContext(
    fs.readFileSync(path.join(hooksDir, "repo-status.js"), "utf8"),
    context,
  );
  return (
    context.module.exports.formatRepoContext as (
      status: unknown,
      options?: { subagent?: boolean; session?: boolean; noPerson?: boolean },
    ) => string
  )(
    {
      repoRoot: "/project",
      matchedRoot: indexState === "not_registered" ? null : "/project",
      indexState,
      cachedChunks: 12,
      daemon: { state: daemonState },
      cliHint,
      ...extra,
    },
    options,
  );
}

async function preGrep(
  pattern: unknown,
  cliHint: string | null = "gmax \"<concept>\" --root '/project' --agent",
  extra: Record<string, unknown> = {},
) {
  const write = vi.fn();
  const readRepoStatus = vi.fn(() => ({ cliHint }));
  const stdin = new EventEmitter();
  Object.assign(stdin, { setEncoding: vi.fn() });
  const context: Record<string, unknown> = {
    process: { stdin, cwd: () => "/project", stdout: { write } },
    // Input is supplied immediately; no real hook timeout is needed.
    setTimeout: vi.fn(),
    require: (name: string) => {
      if (name === "./repo-status") return { readRepoStatus };
      throw Error(`unexpected require ${name}`);
    },
  };
  vm.runInNewContext(
    fs
      .readFileSync(path.join(hooksDir, "pre-grep.js"), "utf8")
      .replace(/main\(\);\s*$/, "globalThis.done=main();"),
    context,
  );
  stdin.emit(
    "data",
    JSON.stringify({ cwd: "/project", tool_input: { pattern, ...extra } }),
  );
  stdin.emit("end");
  await context.done;
  return { write, readRepoStatus };
}

async function preGrepHouse(pattern: string) {
  const write = vi.fn();
  const stdin = new EventEmitter();
  Object.assign(stdin, { setEncoding: vi.fn() });
  const context: Record<string, unknown> = {
    process: { stdin, cwd: () => "/project", stdout: { write } },
    setTimeout: vi.fn(),
    require: (name: string) => {
      if (name === "./repo-status")
        return {
          readRepoStatus: () => ({
            cliHint: "gmax \"<concept>\" --root '/project' --agent",
            houseRules: true,
          }),
        };
      throw Error(`unexpected require ${name}`);
    },
  };
  vm.runInNewContext(
    fs
      .readFileSync(path.join(hooksDir, "pre-grep.js"), "utf8")
      .replace(/main\(\);\s*$/, "globalThis.done=main();"),
    context,
  );
  stdin.emit(
    "data",
    JSON.stringify({ cwd: "/project", tool_input: { pattern } }),
  );
  stdin.emit("end");
  await context.done;
  return JSON.parse(write.mock.calls[0][0]).hookSpecificOutput
    .additionalContext as string;
}

describe("Claude semantic discovery guidance", () => {
  it("directs indexed-repo behavior questions to gmax, then Read", () => {
    const text = repoContext(
      "indexed",
      "unobserved",
      "gmax \"<concept>\" --root '/project' --agent",
    );
    expect(text).toContain("This repo has a semantic index");
    expect(text).toContain("when you do not know the exact name");
    expect(text).toContain(
      "search it first with the gmax semantic_search tool if it is in your tool list, otherwise run gmax \"<question in plain words>\" --root '/project' --agent.",
    );
    expect(text).toContain("Then Read the file:line pointers");
    expect(text).toContain("Use Grep for exact names");
    expect(text).toContain(
      "See the grepmax skill or gmax help-agent for result notation.",
    );
    // One machine's rules stay behind the houseRules setting.
    expect(text).not.toContain("does not register an MCP server");
    expect(text).not.toContain("MCP attachment is client-owned");
    // Caveats that sent agents back to rg are gone.
    expect(text).not.toContain("freshness and embedding compatibility");
    expect(text).not.toContain("model/startup restrictions");
    expect(text).not.toContain("requires gmax on PATH");
    expect(text).not.toContain("suggest an advertised");
  });

  it.each([
    "pending",
    "error",
    "legacy_unknown",
    "metadata_unavailable",
    "store_unavailable",
    "unknown",
  ])("keeps %s readiness unverified without a search instruction", (state) => {
    const text = repoContext(state);
    expect(text).toContain("Current-repo search readiness is unverified");
    expect(text).not.toContain("This repo has a semantic index");
    expect(text).not.toContain("run gmax");
    expect(text).not.toContain("gmax help-agent");
  });

  it("asks once in an unindexed repo, and tells a subagent not to index", () => {
    const absent = repoContext("not_registered");
    expect(absent).toContain("gmax searches code by meaning");
    expect(absent).toContain("Ask the person once whether to index this repo");
    expect(absent).toContain("run gmax add '/project'");
    expect(absent).toContain("run gmax decline '/project'");
    expect(absent).not.toContain("Other registered projects do not cover it");
    expect(absent).not.toContain("requires separate authorization");
    const declined = repoContext("not_registered", "unobserved", null, {
      declined: true,
    });
    expect(declined).not.toContain("Ask the person");
    expect(declined).not.toContain("gmax add");
    const subagent = repoContext(
      "not_registered",
      "unobserved",
      null,
      {},
      {
        subagent: true,
      },
    );
    expect(subagent).not.toContain("Ask the person");
    expect(subagent).toContain("Do not run gmax add");
  });

  it("leaves the search advice to the MCP instructions in the hooks", () => {
    const hint = "gmax \"<concept>\" --root '/project' --agent";
    const session = repoContext(
      "indexed",
      "offline",
      hint,
      {},
      { session: true },
    );
    expect(session).toContain("Registry reports indexed (12 cached chunks)");
    expect(session).toContain("the gmax daemon is offline");
    expect(session).not.toContain("This repo has a semantic index");
    const subagent = repoContext(
      "indexed",
      "offline",
      hint,
      {},
      { subagent: true },
    );
    expect(subagent).toBe(
      'Gmax current repo: "/project"; index=indexed; matchedRoot="/project"; daemon=offline.',
    );
    const house = repoContext(
      "indexed",
      "ready",
      hint,
      { houseRules: true },
      { subagent: true },
    );
    expect(house.split("\n")).toHaveLength(1);
  });

  it("states offline daemons without the house startup rule", () => {
    for (const state of ["offline", "paused", "initializing"]) {
      const text = repoContext("indexed", state);
      expect(text).toContain("Daemon state does not establish query readiness");
      expect(text).toContain(`the gmax daemon is ${state}`);
      expect(text).not.toContain("Do not start services");
    }
    expect(repoContext("indexed")).not.toContain("run gmax");
  });

  it("restores the old not-registered, MCP and offline lines with houseRules", () => {
    const house = { houseRules: true };
    const absent = repoContext("not_registered", "unobserved", null, house);
    expect(absent).toContain(
      "Gmax is not set up for this repo. Other registered projects do not cover it; do not silently search another project. Adding/indexing requires separate authorization.",
    );
    expect(absent).not.toContain("Ask the person");
    expect(absent).not.toContain("run gmax");
    for (const state of ["offline", "paused", "initializing"]) {
      expect(repoContext("indexed", state, null, house)).toContain(
        "Daemon state does not establish query readiness. Do not start services or load models",
      );
    }
    const indexed = repoContext(
      "indexed",
      "unobserved",
      "gmax \"<concept>\" --root '/project' --agent",
      house,
    );
    expect(indexed).toContain(
      "MCP attachment is client-owned: use a Gmax tool only if it is advertised in your actual tool catalog. This hook/CLI hint does not register an MCP server.",
    );
    expect(indexed).toContain(
      "run gmax \"<question in plain words>\" --root '/project' --agent first",
    );
  });

  it.each([
    ["where authentication happens", "where authentication happens"],
    ["heartbeat|ping|keepalive", "heartbeat ping keepalive"],
    ["(?i)reconnect|resubscribe|restore", "reconnect resubscribe restore"],
    ["dosdevices|sandbox|wine", "dosdevices sandbox wine"],
    // Patterns an agent actually grepped while guessing at a behavior.
    ["(?i)keep.?alive|NoOp|heartbeat|ping", "keep alive NoOp heartbeat ping"],
    [
      "(?i)reconnect|resubscribe|re-?login|restore",
      "reconnect resubscribe re login restore",
    ],
    [
      "(?i)(dry.?run|confirm|read.?only|allow.?write|safe)",
      "dry run confirm read only allow write safe",
    ],
    ["keep.?alive|heartbeat|ping", "keep alive heartbeat ping"],
    ["(heartbeat|ping|keepalive)", "heartbeat ping keepalive"],
  ])(
    "adds informational context for %s without blocking or modifying Grep",
    async (pattern, query) => {
      const { write, readRepoStatus } = await preGrep(pattern);
      expect(readRepoStatus).toHaveBeenCalledWith("/project");
      expect(write).toHaveBeenCalledTimes(1);
      const output = JSON.parse(write.mock.calls[0][0]);
      expect(Object.keys(output)).toEqual(["hookSpecificOutput"]);
      expect(Object.keys(output.hookSpecificOutput)).toEqual([
        "hookEventName",
        "additionalContext",
      ]);
      expect(output.hookSpecificOutput.hookEventName).toBe("PreToolUse");
      expect(output.hookSpecificOutput.additionalContext).toBe(
        `This repo has a semantic index: when you are guessing names for a behavior, search it first with the gmax semantic_search tool if it is in your tool list, otherwise run gmax "${query}" --root '/project' --agent -m 5. Then Read the file:line pointers it returns. Use Grep for exact names.`,
      );
    },
  );

  it("keeps the house wording in the Grep hint when houseRules is on", async () => {
    const { write } = await preGrep("heartbeat|ping|keepalive", undefined, {});
    expect(write).toHaveBeenCalledTimes(1);
    const house = await preGrepHouse("heartbeat|ping|keepalive");
    expect(house).toBe(
      `This repo has a semantic index: when you are guessing names for a behavior, run gmax "heartbeat ping keepalive" --root '/project' --agent -m 5 first, then Read the file:line pointers it returns. Use Grep for exact names and honor explicit query/startup limits.`,
    );
  });

  it.each([
    "heartbeat",
    "heartbeat ping",
    "heartbeat|ping",
    "heartbeat|ping|",
    "keepAlive",
    "NoOp|heartbeat|ping",
    "KEEPALIVE|HEARTBEAT|PING",
    "keep_alive|heartbeat|ping",
    "src/auth/handler",
    "src/auth handler code",
    "src/auth|lib/auth|test/auth",
    "foo.bar|heartbeat|ping",
    "dosdevices|sandbox|z:",
    "class|function|import",
    "UserService|AuthGuard|JwtStrategy",
    "const auth handler",
    '"where auth happens"',
    "auth.handler handles requests",
    null,
    42,
  ])(
    "leaves literal, identifier and code pattern %j alone",
    async (pattern) => {
      const { write, readRepoStatus } = await preGrep(pattern);
      expect(write).not.toHaveBeenCalled();
      expect(readRepoStatus).not.toHaveBeenCalled();
    },
  );

  it.each([
    { path: "docs/plans" },
    { path: "/project/docs" },
    { glob: "*.md" },
    { type: "md" },
  ])("stays quiet for a Grep kept to docs or plans: %j", async (extra) => {
    const { write } = await preGrep(
      "heartbeat|ping|keepalive",
      undefined,
      extra,
    );
    expect(write).not.toHaveBeenCalled();
  });

  it.each([{ path: "src" }, { glob: "!*.md" }, { type: "ts" }])(
    "still suggests for a Grep outside docs: %j",
    async (extra) => {
      const { write } = await preGrep(
        "heartbeat|ping|keepalive",
        undefined,
        extra,
      );
      expect(write).toHaveBeenCalledTimes(1);
    },
  );

  it("does not suggest a search without a current-repo CLI hint", async () => {
    const { write } = await preGrep("heartbeat|ping|keepalive", null);
    expect(write).not.toHaveBeenCalled();
  });
});

const preBashMarkers = new Map<string, number>();

async function preBash(command: string, sessionId = "session") {
  const write = vi.fn();
  const readRepoStatus = vi.fn(() => ({
    cliHint: "gmax \"<concept>\" --root '/project' --agent",
  }));
  const stdin = new EventEmitter();
  Object.assign(stdin, { setEncoding: vi.fn() });
  const context: Record<string, unknown> = {
    process: { stdin, cwd: () => "/project", stdout: { write } },
    setTimeout: vi.fn(),
    Date,
    require: (name: string) => {
      if (name === "./repo-status") return { readRepoStatus };
      if (name === "path") return path;
      if (name === "os") return { tmpdir: () => "/tmp" };
      if (name === "fs") {
        return {
          statSync: (marker: string) => {
            if (!preBashMarkers.has(marker)) throw Error("missing");
            return { mtimeMs: preBashMarkers.get(marker) };
          },
          writeFileSync: (marker: string) =>
            preBashMarkers.set(marker, Date.now()),
        };
      }
      throw Error(`unexpected require ${name}`);
    },
  };
  vm.runInNewContext(
    fs
      .readFileSync(path.join(hooksDir, "pre-grep.js"), "utf8")
      .replace(/main\(\);\s*$/, "globalThis.done=main();"),
    context,
  );
  stdin.emit(
    "data",
    JSON.stringify({
      cwd: "/project",
      session_id: sessionId,
      tool_name: "Bash",
      tool_input: { command },
    }),
  );
  stdin.emit("end");
  await context.done;
  return write;
}

describe("Claude semantic discovery guidance on shell searches", () => {
  it.each([
    'rg "keep.?alive|heartbeat|ping" src',
    'rg -n "how are sessions renewed" packages',
    'grep -rE "retry\\|backoff\\|reconnect" src',
    'cd src && rg "login|session|token"',
    'rg "login|session|token" src docs',
    'rg -g "!*.md" "login|session|token"',
    'rg -t ts "login|session|token"',
  ])("suggests gmax for %s", async (command) => {
    const write = await preBash(command, `yes-${command}`);
    expect(write).toHaveBeenCalledTimes(1);
    expect(
      JSON.parse(write.mock.calls[0][0]).hookSpecificOutput.additionalContext,
    ).toContain("Use rg for exact names");
  });

  it.each([
    'ls | rg "login|session|token"',
    'rg -F "how are sessions renewed"',
    'rg "login|session|token" app.log',
    'rg "login|session|token" .dev/logs',
    'rg "login|session|token" src/a.ts',
    'rg "login|session|token" /elsewhere',
    'grep "login|session|token" src',
    "rg createDb",
    'rg "createDb|allowProd|host"',
    'cat <<E\nrg "login|session|token"\nE',
    'echo rg "login|session|token"',
    "rg --files",
    "git status",
    'rg "login|session|token" docs/plans',
    'rg -n "how are sessions renewed" docs',
    'rg "login|session|token" docs plans',
    'rg -t md "login|session|token"',
    'rg -tmd "login|session|token"',
    'rg --type=markdown "login|session|token"',
    'rg -g "*.md" "login|session|token"',
    'rg --glob=docs/**/*.md "login|session|token"',
    'grep -r --include=*.md "login\\|session\\|token" .',
  ])("stays quiet for %s", async (command) => {
    expect(await preBash(command, `no-${command}`)).not.toHaveBeenCalled();
  });

  it("gives a runnable command built from the searched words", async () => {
    const write = await preBash(
      'rg -n "(?i)keep.?alive|heartbeat|ping" src',
      "runnable",
    );
    expect(
      JSON.parse(write.mock.calls[0][0]).hookSpecificOutput.additionalContext,
    ).toContain(
      "otherwise run gmax \"keep alive heartbeat ping\" --root '/project' --agent -m 5.",
    );
  });

  it("repeats a hint at most once per 30 minutes per session", async () => {
    const command = 'rg "login|session|token"';
    expect(await preBash(command, "repeat")).toHaveBeenCalledTimes(1);
    expect(await preBash(command, "repeat")).not.toHaveBeenCalled();
    expect(await preBash(command, "other")).toHaveBeenCalledTimes(1);
  });
});
