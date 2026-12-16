// Records the daemon's IPC contract: every socket command and read verb, sent
// to a real daemon on a throwaway home, with each request and answer saved as a
// normalized fixture, plus the store schema. tests/ipc-contract-fixtures.test.ts
// reruns it and compares. See tests/fixtures/ipc-contract/README.md.
//
//   node --import tsx scripts/record-ipc-fixtures.ts            # new ipc-capture directory
//   node --import tsx scripts/record-ipc-fixtures.ts --out DIR  # write elsewhere
//   ... --stop-after STEP --keep   # stop after STEP and keep the store there
//   ... --prepare                   # write a fresh, empty recording root and
//                                   # its env.sh, for a daemon started by hand
//   ... --against SOCKET --only RE --out DIR
//                                   # replay the steps named by RE against
//                                   # another daemon serving the root
//
// Never touches the live ~/.gmax: the daemon runs with HOME and GMAX_HOME in a
// temp directory, gets a copy of the ONNX models and grammars, embeds on CPU,
// and has the LLM disabled. No model larger than the small embedding pair loads.
import { type ChildProcess, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

const reference = require("./reference.cjs").reference();
const GMAX_ROOT = reference.root;
const DEFAULT_OUT = path.resolve("ipc-capture");

// --- Fixture repositories ----------------------------------------------------

const REPO_FILES: Record<string, string> = {
  "src/math.ts": `export function add(a: number, b: number): number {
  return a + b;
}

export function multiply(a: number, b: number): number {
  let result = 0;
  for (let i = 0; i < b; i++) result = add(result, a);
  return result;
}

export class Calculator {
  private readonly values: number[] = [];

  push(value: number): Calculator {
    this.values.push(value);
    return this;
  }

  total(): number {
    return this.values.reduce((sum, value) => add(sum, value), 0);
  }
}
`,
  "src/format.ts": `export function formatResult(label: string, value: number): string {
  return \`\${label}: \${value.toFixed(2)}\`;
}

export function unusedHelper(): string {
  return "never called";
}
`,
  "src/app.ts": `import { formatResult } from "./format";
import { Calculator, multiply } from "./math";

export function computeTotal(values: number[]): number {
  const calc = new Calculator();
  for (const value of values) calc.push(value);
  return calc.total();
}

export function runApp(): string {
  const total = computeTotal([1, 2, 3]);
  const area = multiply(4, 5);
  return formatResult("total", total) + " " + formatResult("area", area);
}
`,
  "tests/math.test.ts": `import { add, multiply } from "../src/math";

describe("math", () => {
  it("adds two numbers", () => {
    expect(add(2, 3)).toBe(5);
  });

  it("multiplies by repeated addition", () => {
    expect(multiply(3, 4)).toBe(12);
  });
});
`,
  "py/stats.py": `def total(values):
    """Sum a list of numbers."""
    result = 0
    for value in values:
        result += value
    return result


def mean(values):
    """Average of a list of numbers."""
    if not values:
        return 0
    return total(values) / len(values)


class Summary:
    def __init__(self, values):
        self.values = values

    def describe(self):
        return f"mean={mean(self.values)} total={total(self.values)}"
`,
  "swift/Greeter.swift": `import Foundation

func formatGreeting(_ name: String) -> String {
    return "Hello, \\(name)!"
}

struct Greeter {
    let prefix: String

    func greet(_ name: String) -> String {
        return prefix + formatGreeting(name)
    }
}

final class GreeterService {
    private let greeter = Greeter(prefix: "> ")

    func welcome(names: [String]) -> [String] {
        return names.map { greeter.greet($0) }
    }
}
`,
  "README.md": `# Fixture calculator

A small calculator used to record the gmax daemon's IPC answers.

## Usage

Create a \`Calculator\`, push values onto it, and call \`total\` to sum them.
\`runApp\` prints a formatted total and an area.
`,
  "docs/guide.md": `# Guide

## Adding numbers

\`add\` returns the sum of two numbers. \`multiply\` repeats \`add\`.

## Greeting people

The Swift \`Greeter\` builds a greeting line with \`formatGreeting\`.

## Statistics

The Python \`mean\` divides \`total\` by the number of values.
`,
};

// A second project, used for search-v2 across projects and for remove.
const SCRATCH_FILES: Record<string, string> = {
  "notes.md": `# Scratch notes

Temporary notes about the calculator total.
`,
  "util.ts": `export function clamp(value: number, low: number, high: number): number {
  return Math.min(high, Math.max(low, value));
}
`,
};

function writeTree(root: string, files: Record<string, string>): void {
  for (const [rel, body] of Object.entries(files)) {
    const file = path.join(root, rel);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    // A file already holding its text is left alone, so a replay against a
    // watching daemon does not touch its modification time.
    let current: string | undefined;
    try {
      current = fs.readFileSync(file, "utf8");
    } catch {}
    if (current !== body) fs.writeFileSync(file, body);
  }
}

// --- Daemon and socket -------------------------------------------------------

interface Exchange {
  /** Every JSON line the daemon wrote, in order. */
  lines: Record<string, unknown>[];
  /** Set when the socket errored or closed without a line. */
  transportError?: string;
}

function send(
  socketPath: string,
  request: Record<string, unknown>,
  timeoutMs = 300_000,
): Promise<Exchange> {
  return new Promise((resolve) => {
    const lines: Record<string, unknown>[] = [];
    let buf = "";
    let settled = false;
    const finish = (transportError?: string) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      socket.destroy();
      resolve(transportError ? { lines, transportError } : { lines });
    };
    const socket = net.createConnection({ path: socketPath });
    const timer = setTimeout(() => finish("timeout"), timeoutMs);
    socket.on("connect", () => socket.write(`${JSON.stringify(request)}\n`));
    socket.on("data", (chunk) => {
      buf += chunk.toString();
      let nl = buf.indexOf("\n");
      while (nl !== -1) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        if (line.trim()) lines.push(JSON.parse(line));
        nl = buf.indexOf("\n");
      }
    });
    socket.on("error", (err) =>
      finish((err as NodeJS.ErrnoException).code ?? err.message),
    );
    socket.on("close", () => finish(lines.length ? undefined : "closed"));
  });
}

async function waitFor<T>(
  label: string,
  probe: () => Promise<T | undefined>,
  timeoutMs: number,
): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await probe();
    if (value !== undefined) return value;
    if (Date.now() > deadline)
      throw new Error(`timed out waiting for ${label}`);
    await new Promise((r) => setTimeout(r, 200));
  }
}

// --- Normalization -----------------------------------------------------------

// What is replaced, so a rerun on the same machine writes identical files:
// - temp paths: the repo, scratch project, gmax home, user home and temp root
//   become <repo>, <scratch>, <home>, <user-home> and <tmp>;
// - pids become <pid>, the package version <version>, ISO times <time>,
//   epoch-millisecond values <epoch-ms>;
// - numbers under keys that measure time, bytes, memory or host capacity
//   become <number> or <host>;
// - non-integer numbers (scores, distances) are rounded to 4 decimals.
const PID_KEY = /^(pid|ppid|workerPid|ownerPid)$/i;
const DURATION_KEY = /^(ts|uptime|uptimeMs)$/;
const HOST_KEY =
  /^(affinityCpus|quotaCpus|quotaStatus|effectiveCpus|automaticWorkerThreads|platform)$/;
const VOLATILE_NUMBER_KEY =
  /(Ms|At|Time|Seconds|Sec)$|^(at|time)$|[Bb]ytes|[Dd]uration|[Ee]lapsed|[Rr]ss|[Hh]eap|[Mm]emory|Mb$|MB$|^(free|available|used)/;
const SEMVER = /^\d+\.\d+\.\d+(-[\w.]+)?$/;
const ISO_TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z$/;

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;

export interface Normalizer {
  replacements: Array<[string, string]>;
  /** Row ids are random; each fixture numbers them in order of appearance. */
  uuids: Map<string, string>;
}

function normalizeString(value: string, n: Normalizer): string {
  let out = value;
  for (const [from, to] of n.replacements) out = out.split(from).join(to);
  if (ISO_TIME.test(out)) return "<time>";
  return out.replace(UUID, (id) => {
    let label = n.uuids.get(id);
    if (!label) {
      label = `<uuid-${n.uuids.size + 1}>`;
      n.uuids.set(id, label);
    }
    return label;
  });
}

function normalizeValue(value: unknown, n: Normalizer, key?: string): unknown {
  if (key !== undefined && value !== null && value !== undefined) {
    if (PID_KEY.test(key) && typeof value === "number") return "<pid>";
    if (DURATION_KEY.test(key) && typeof value === "number")
      return "<duration>";
    if (HOST_KEY.test(key)) return "<host>";
    if (key === "version" && typeof value === "string" && SEMVER.test(value))
      return "<version>";
  }
  if (typeof value === "string") return normalizeString(value, n);
  if (typeof value === "number") {
    // A volume with 1–10 TB free falls in the epoch-millisecond range.
    if (key === "freeBytesBefore" || key === "freeBytesAfter") return "<number>";
    if (Number.isInteger(value) && value >= 1e12 && value < 1e13)
      return "<epoch-ms>";
    if (key !== undefined && VOLATILE_NUMBER_KEY.test(key)) return "<number>";
    if (!Number.isInteger(value)) return Number(value.toFixed(4));
    return value;
  }
  if (Array.isArray(value)) return value.map((v) => normalizeValue(v, n));
  if (value && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(orderPair(value))) {
      out[normalizeString(k, n)] = normalizeValue(v, n, k);
    }
    return out;
  }
  return value;
}

type PairEnd = { path?: unknown; startLine?: unknown };

/**
 * vector.surprises pairs are undirected, and which chunk lands in `source`
 * depends on table scan order, which follows random row ids. Put the end with
 * the smaller path and line first.
 */
function orderPair(value: object): object {
  const pair = value as { source?: PairEnd; target?: PairEnd };
  const a = pair.source;
  const b = pair.target;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return value;
  const key = (end: PairEnd) =>
    `${String(end.path)}\u0000${String(end.startLine).padStart(9, "0")}`;
  if (key(a) <= key(b)) return value;
  return { ...value, source: b, target: a };
}

// --- Recording ---------------------------------------------------------------

interface Step {
  name: string;
  request: Record<string, unknown>;
  note?: string;
}

interface RecordedStep {
  name: string;
  note?: string;
  request: unknown;
  /** One answer for request/response commands. */
  response?: unknown;
  /**
   * Streaming commands. How many progress lines arrive depends on timing, so
   * only the distinct key sets of the progress lines are kept, then the done
   * line in full. Heartbeat lines are dropped.
   */
  stream?: { progressKeys: string[][]; done: unknown };
  transportError?: string;
}

function summarizeStream(lines: Record<string, unknown>[], n: Normalizer) {
  const progress = lines.filter((l) => l.type === "progress");
  const done = lines.find((l) => l.type === "done") ?? lines.at(-1);
  const keySets = new Map<string, string[]>();
  for (const line of progress) {
    const keys = Object.keys(line).sort();
    keySets.set(keys.join(","), keys);
  }
  return {
    progressKeys: [...keySets.values()].sort((a, b) =>
      a.join(",").localeCompare(b.join(",")),
    ),
    done: normalizeValue(done, n),
  };
}

const STREAMING = new Set([
  "add",
  "ensure-project",
  "index",
  "remove",
  "repair-v2",
  "summarize",
]);

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  const outIdx = args.indexOf("--out");
  const outDir = path.resolve(outIdx >= 0 ? args[outIdx + 1] : DEFAULT_OUT);
  if (!args.includes("--prepare") && fs.existsSync(outDir) && fs.readdirSync(outDir).length)
    throw new Error("Record into a new or empty directory. Keep committed IPC expectations immutable.");
  console.error(`IPC reference ${reference.commit} dist ${reference.distSha256}`);
  const rawIdx = args.indexOf("--raw");
  const rawDir = rawIdx >= 0 ? path.resolve(args[rawIdx + 1]) : null;
  const keep = args.includes("--keep");
  const stopIdx = args.indexOf("--stop-after");
  const stopAfter = stopIdx >= 0 ? args[stopIdx + 1] : null;
  const againstIdx = args.indexOf("--against");
  if (againstIdx >= 0) {
    if (outIdx < 0)
      throw new Error(
        "--against needs --out, so a replay never overwrites the fixtures",
      );
    const onlyIdx = args.indexOf("--only");
    await replayAgainst(
      args[againstIdx + 1],
      new RegExp(onlyIdx >= 0 ? args[onlyIdx + 1] : "."),
      outDir,
    );
    return;
  }
  if (args.includes("--prepare")) {
    const root = prepareRoot();
    const lines = [
      "# Source before starting a daemon on this root, as the recorder starts one.",
      "for v in $(compgen -e | grep -E '^(GMAX_|VITEST)'); do unset \"$v\"; done",
      ...Object.entries(daemonOverrides(root)).map(
        ([k, v]) => `export ${k}='${v}'`,
      ),
    ];
    fs.writeFileSync(path.join(root.tmp, "env.sh"), `${lines.join("\n")}\n`);
    console.log(root.tmp);
    return;
  }

  const started = Date.now();
  const phase = (label: string) =>
    console.error(`[${((Date.now() - started) / 1000).toFixed(1)}s] ${label}`);
  const root = prepareRoot();
  const { tmp, gmaxHome, repo, scratch, socketPath } = root;
  const n = normalizerFor(root);

  const env: NodeJS.ProcessEnv = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (!/^(GMAX_|VITEST|NODE_OPTIONS$|NODE_PATH$)/.test(k)) env[k] = v;
  }
  Object.assign(env, daemonOverrides(root));

  phase("fixture repos written; starting daemon");
  const logFile = path.join(tmp, "daemon.log");
  const logFd = fs.openSync(logFile, "a");
  const daemon: ChildProcess = spawn(
    process.execPath,
    [
      reference.entry,
      "watch",
      "--daemon",
    ],
    { cwd: tmp, env: { ...env, GMAX_PACKAGE_ROOT: GMAX_ROOT, GMAX_NODE_ENTRY: reference.entry }, stdio: ["ignore", logFd, logFd] },
  );
  let exited = false;
  const exitPromise = new Promise<void>((resolve) =>
    daemon.once("exit", () => {
      exited = true;
      resolve();
    }),
  );

  const recorded: RecordedStep[] = [];
  const rawLog: Array<{ name: string; request: unknown; exchange: Exchange }> =
    [];

  const run = async (step: Step): Promise<Exchange> => {
    const { entry, exchange } = await exchangeStep(socketPath, step, n);
    rawLog.push({ name: step.name, request: step.request, exchange });
    recorded.push(entry);
    return exchange;
  };

  try {
    await waitFor(
      "daemon ready",
      async () => {
        if (exited) throw new Error(`daemon exited; see ${logFile}`);
        if (!fs.existsSync(socketPath)) return undefined;
        const { lines } = await send(socketPath, { cmd: "ping" }, 2000);
        return lines[0]?.ok === true && lines[0]?.ready === true
          ? true
          : undefined;
      },
      120_000,
    );

    phase("daemon ready");
    const steps = buildSteps(repo, scratch, gmaxHome);
    for (const step of steps) {
      if (step.name === "__settle") {
        await settle(socketPath);
        continue;
      }
      await run(step);
      if (step.name === stopAfter) break;
    }

    phase("commands recorded; shutting down");
    // shutdown is last: its answer is followed by the process exiting.
    await run(SHUTDOWN_STEP);
    // An IPC shutdown releases the store but leaves process exit to the event
    // loop; give it a moment, then end it the way a service manager would.
    await Promise.race([exitPromise, new Promise((r) => setTimeout(r, 5_000))]);
    if (!exited) {
      daemon.kill("SIGTERM");
      await Promise.race([
        exitPromise,
        new Promise((r) => setTimeout(r, 30_000)),
      ]);
    }
    if (!exited) throw new Error("daemon did not exit after shutdown");

    phase("daemon exited");
    const schema = await readStoreSchema(path.join(gmaxHome, "lancedb"), n);

    fs.mkdirSync(path.join(outDir, "commands"), { recursive: true });
    for (const old of fs.readdirSync(path.join(outDir, "commands"))) {
      if (old.endsWith(".json")) fs.rmSync(path.join(outDir, "commands", old));
    }
    const names = new Set<string>();
    for (const entry of recorded) {
      if (names.has(entry.name))
        throw new Error(`duplicate step ${entry.name}`);
      names.add(entry.name);
      fs.writeFileSync(
        path.join(outDir, "commands", `${entry.name}.json`),
        `${JSON.stringify(entry, null, 2)}\n`,
      );
    }
    fs.writeFileSync(
      path.join(outDir, "sequence.json"),
      `${JSON.stringify(
        recorded.map((r) => r.name),
        null,
        2,
      )}\n`,
    );
    fs.writeFileSync(
      path.join(outDir, "store-schema.json"),
      `${JSON.stringify(schema, null, 2)}\n`,
    );
    if (rawDir) {
      fs.mkdirSync(rawDir, { recursive: true });
      fs.writeFileSync(
        path.join(rawDir, "raw.json"),
        JSON.stringify(rawLog, null, 2),
      );
      fs.copyFileSync(logFile, path.join(rawDir, "daemon.log"));
    }
    console.log(`wrote ${recorded.length} fixtures to ${outDir}`);
  } finally {
    if (!exited) {
      daemon.kill("SIGTERM");
      await Promise.race([
        exitPromise,
        new Promise((r) => setTimeout(r, 30_000)),
      ]);
      if (!exited) daemon.kill("SIGKILL");
    }
    fs.closeSync(logFd);
    if (!keep) fs.rmSync(tmp, { recursive: true, force: true });
    else console.log(`kept ${tmp}`);
  }
}

const SHUTDOWN_STEP: Step = {
  name: "shutdown",
  request: { cmd: "shutdown", reason: "ipc-fixture" },
};

/**
 * Sends 1 step and normalizes the answer as a fixture: a streaming command's
 * progress key sets and done line, else its answer line(s).
 */
async function exchangeStep(
  socketPath: string,
  step: Step,
  n: Normalizer,
): Promise<{ entry: RecordedStep; exchange: Exchange }> {
  if (step.request.generation === "<generation>") {
    // The document bridge echoes the generation ping reported.
    const { lines } = await send(socketPath, { cmd: "ping" }, 10_000);
    step.request.generation = lines[0]?.resourceGeneration;
  }
  const exchange = await send(socketPath, step.request);
  n.uuids.clear();
  const entry: RecordedStep = {
    name: step.name,
    ...(step.note ? { note: step.note } : {}),
    request: normalizeValue(step.request, n),
  };
  const streamed =
    STREAMING.has(String(step.request.cmd)) &&
    exchange.lines.some((l) => l.type === "done" || l.type === "progress");
  if (streamed) entry.stream = summarizeStream(exchange.lines, n);
  else if (exchange.lines.length === 1)
    entry.response = normalizeValue(exchange.lines[0], n);
  else entry.response = exchange.lines.map((l) => normalizeValue(l, n));
  if (exchange.transportError) entry.transportError = exchange.transportError;
  return { entry, exchange };
}

/**
 * Replays the steps whose names match `only` against a daemon some other
 * process serves on `socketPath` at the fixed root: a fresh one from
 * `--prepare`, or a store copy kept with `--stop-after STEP --keep`. Each is
 * normalized as recording does. A `__settle` runs when a step since the
 * previous one was replayed, and `shutdown` is sent last (written as a
 * fixture when `only` matches it). The fixture trees are rewritten where
 * they differ, since some verbs read source files.
 */
async function replayAgainst(
  socketPath: string,
  only: RegExp,
  outDir: string,
): Promise<void> {
  const root = rootPaths(path.join("/tmp", "gmax-ipc-contract"));
  writeTree(root.repo, REPO_FILES);
  writeTree(root.scratch, SCRATCH_FILES);
  const n = normalizerFor(root);
  fs.mkdirSync(path.join(outDir, "commands"), { recursive: true });
  const replayed: string[] = [];
  const write = (entry: RecordedStep) => {
    fs.writeFileSync(
      path.join(outDir, "commands", `${entry.name}.json`),
      `${JSON.stringify(entry, null, 2)}\n`,
    );
    replayed.push(entry.name);
  };
  let sinceSettle = false;
  for (const step of buildSteps(root.repo, root.scratch, root.gmaxHome)) {
    if (step.name === "__settle") {
      if (sinceSettle) await settle(socketPath);
      sinceSettle = false;
      continue;
    }
    if (!only.test(step.name)) continue;
    write((await exchangeStep(socketPath, step, n)).entry);
    sinceSettle = true;
  }
  const { entry } = await exchangeStep(socketPath, { ...SHUTDOWN_STEP }, n);
  if (only.test(SHUTDOWN_STEP.name)) write(entry);
  fs.writeFileSync(
    path.join(outDir, "sequence.json"),
    `${JSON.stringify(replayed, null, 2)}\n`,
  );
  console.log(`replayed ${replayed.length} requests into ${outDir}`);
}

interface RecordingRoot {
  tmp: string;
  home: string;
  gmaxHome: string;
  repo: string;
  scratch: string;
  socketPath: string;
}

function rootPaths(tmp: string): RecordingRoot {
  const gmaxHome = path.join(tmp, "data");
  return {
    tmp,
    home: path.join(tmp, "home"),
    gmaxHome,
    repo: path.join(tmp, "repo"),
    scratch: path.join(tmp, "scratch"),
    socketPath: path.join(gmaxHome, "daemon.sock"),
  };
}

function normalizerFor(root: RecordingRoot): Normalizer {
  return {
    // Longest first so <repo> wins over <tmp>.
    replacements: [
      [root.repo, "<repo>"],
      [root.scratch, "<scratch>"],
      [root.gmaxHome, "<home>"],
      [root.home, "<user-home>"],
      [root.tmp, "<tmp>"],
      [GMAX_ROOT, "<gmax>"],
    ],
    uuids: new Map(),
  };
}

/** The variables the daemon runs with, over the caller's minus GMAX_* and VITEST*. */
function daemonOverrides(root: RecordingRoot): Record<string, string> {
  return {
    HOME: root.home,
    GMAX_HOME: root.gmaxHome,
    GMAX_EMBED_MODE: "cpu",
    GMAX_WORKER_THREADS: "1",
    // The LLM stays off (no llmEnabled in config.json); these make sure that
    // even a regression cannot reach a real model or server.
    GMAX_LLM_MODEL: path.join(root.tmp, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(root.tmp, "no-llama-server"),
    GMAX_LLM_PORT: "9",
  };
}

/**
 * A fresh recording root: an empty gmax home, a user home holding copies of
 * the ONNX models and grammars, and the 2 fixture projects.
 */
function prepareRoot(): RecordingRoot {
  const realModels = path.join(os.homedir(), ".gmax", "models");
  const realGrammars = path.join(os.homedir(), ".gmax", "grammars");
  for (const dir of [realModels, realGrammars]) {
    if (!fs.existsSync(dir))
      throw new Error(`${dir} is missing; run gmax setup first`);
  }
  const root = rootPaths(claimRecordingRoot());
  fs.mkdirSync(path.join(root.home, ".gmax"), { recursive: true });
  fs.mkdirSync(root.gmaxHome, { recursive: true, mode: 0o700 });
  fs.cpSync(realModels, path.join(root.home, ".gmax", "models"), {
    recursive: true,
  });
  fs.cpSync(realGrammars, path.join(root.home, ".gmax", "grammars"), {
    recursive: true,
  });
  // The pinned daemon checks this copy against its own lock with uv offline.
  // Never let an optimize request install into the caller's environment.
  const runtime = process.env.GMAX_IPC_CLEANUP_ENV;
  if (runtime) {
    const project = path.join(GMAX_ROOT, "lance-maintenance");
    const digest = createHash("sha256")
      .update(fs.readFileSync(path.join(project, "pyproject.toml")))
      .update(fs.readFileSync(path.join(project, "uv.lock")))
      .digest("hex")
      .slice(0, 16);
    const target = path.join(root.home, ".gmax", "runtimes", `lance-cleanup-${digest}`);
    fs.cpSync(fs.realpathSync(runtime), target, {
      recursive: true,
      verbatimSymlinks: true,
    });
  }
  writeTree(root.repo, REPO_FILES);
  writeTree(root.scratch, SCRATCH_FILES);
  return root;
}

/**
 * The recording root is a fixed path, not a random temp name: chunk text and
 * so the stored vectors include each file's absolute path, and a different
 * path on every run would change every score. It is short because the socket
 * path must stay under the 104-byte sun_path cap. A root left by a crashed run
 * is removed; one whose daemon is still alive refuses the run.
 */
function claimRecordingRoot(): string {
  const root = path.join("/tmp", "gmax-ipc-contract");
  if (fs.existsSync(root)) {
    let pid = Number.NaN;
    try {
      pid = Number(
        fs.readFileSync(path.join(root, "data", "daemon.pid"), "utf8").trim(),
      );
    } catch {}
    if (Number.isSafeInteger(pid) && pid > 0) {
      let alive = true;
      try {
        process.kill(pid, 0);
      } catch {
        alive = false;
      }
      if (alive)
        throw new Error(
          `${root} belongs to a running recording (daemon PID ${pid})`,
        );
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
  fs.mkdirSync(root, { mode: 0o700 });
  return fs.realpathSync(root);
}

/** Wait until the daemon reports no project is indexing. */
async function settle(socketPath: string): Promise<void> {
  await waitFor(
    "projects settled",
    async () => {
      const { lines } = await send(socketPath, { cmd: "status" }, 10_000);
      const projects = (lines[0]?.projects ?? []) as Array<{
        status?: string;
        indexState?: {
          indexing?: boolean;
          catchupRunning?: boolean;
          pendingFiles?: number;
          watcherRecovery?: { lastScan?: { outcome?: string } };
        };
      }>;
      const busy = projects.some(
        (p) =>
          p.status === "pending" ||
          p.status === "indexing" ||
          p.indexState?.indexing === true ||
          p.indexState?.catchupRunning === true ||
          (p.indexState?.pendingFiles ?? 0) > 0 ||
          p.indexState?.watcherRecovery?.lastScan?.outcome === "running",
      );
      return busy ? undefined : true;
    },
    120_000,
  );
}

async function readStoreSchema(lancedbDir: string, n: Normalizer) {
  const { connect } = require(path.join(GMAX_ROOT, "dist/lib/store/lance-sdk.js"));
  const db = await connect(lancedbDir);
  const tables: Record<string, unknown> = {};
  for (const name of (await db.tableNames()).sort()) {
    const table = await db.openTable(name);
    const schema = await table.schema();
    const indices = await table.listIndices();
    tables[name] = {
      fields: schema.fields.map((f) => ({
        name: f.name,
        type: String(f.type),
        nullable: f.nullable,
        ...(f.metadata && f.metadata.size
          ? { metadata: Object.fromEntries(f.metadata) }
          : {}),
      })),
      ...(schema.metadata && schema.metadata.size
        ? { metadata: Object.fromEntries(schema.metadata) }
        : {}),
      indices: indices
        .map((i) => ({
          name: i.name,
          indexType: i.indexType,
          columns: i.columns,
        }))
        .sort((a, b) => a.name.localeCompare(b.name)),
    };
    table.close();
  }
  db.close();
  return normalizeValue({ tables }, n);
}

function buildSteps(repo: string, scratch: string, gmaxHome: string): Step[] {
  const scope = { projectRoot: repo };
  const graph = (verb: string, payload: Record<string, unknown>): Step => ({
    name: verb,
    request: {
      cmd: verb,
      ...scope,
      inPrefixes: [],
      excludePrefixes: [],
      ...payload,
    },
  });
  const docContext = {
    contractVersion: 1,
    checkout: repo,
    projectRoot: repo,
    store: path.join(gmaxHome, "lancedb"),
  };
  return [
    { name: "ping", request: { cmd: "ping" } },
    { name: "unknown-command--error", request: { cmd: "no-such-command" } },

    // Indexing: add both projects, then let any lease-started catchup finish.
    { name: "add--error", request: { cmd: "add" } },
    { name: "add", request: { cmd: "add", root: repo } },
    { name: "add--scratch", request: { cmd: "add", root: scratch } },
    { name: "__settle", request: {} },
    // Symbol lookups and hybrid search read the full-text index.
    { name: "fts-build", request: { cmd: "fts-build" } },
    { name: "status", request: { cmd: "status" } },
    { name: "project-stats", request: { cmd: "project-stats", root: repo } },
    {
      name: "project-stats--error",
      request: { cmd: "project-stats", root: path.join(repo, "missing") },
    },
    { name: "ensure-project", request: { cmd: "ensure-project", root: repo } },
    { name: "ensure-project--error", request: { cmd: "ensure-project" } },
    {
      name: "index--dry-run",
      request: { cmd: "index", root: repo, dryRun: true },
    },
    { name: "index", request: { cmd: "index", root: repo } },
    { name: "index--error", request: { cmd: "index" } },
    { name: "__settle", request: {} },

    // Watch leases.
    {
      name: "watch",
      request: {
        cmd: "watch",
        root: repo,
        holder: "fixture",
        pid: process.pid,
        ttlMs: 600000,
      },
    },
    {
      name: "watch--pinned",
      request: {
        cmd: "watch",
        root: repo,
        holder: "fixture-pin",
        pinned: true,
      },
    },
    { name: "watch--error", request: { cmd: "watch" } },
    {
      name: "unwatch",
      request: { cmd: "unwatch", root: repo, holder: "fixture-pin" },
    },
    { name: "unwatch--error", request: { cmd: "unwatch" } },

    // Search.
    {
      name: "search",
      request: {
        cmd: "search",
        projectRoot: repo,
        query: "add two numbers together",
        limit: 5,
      },
    },
    {
      name: "search--options",
      request: {
        cmd: "search",
        projectRoot: repo,
        query: "greeting a person by name",
        limit: 3,
        maxPerFile: 1,
        pathPrefix: "swift",
        explain: true,
        includeSkeletons: true,
        includeGraph: true,
      },
    },
    { name: "search--error", request: { cmd: "search", projectRoot: repo } },
    {
      name: "search--error-limit",
      request: { cmd: "search", projectRoot: repo, query: "x", limit: 0 },
    },
    {
      name: "search-v2",
      request: {
        cmd: "search-v2",
        projectRoot: repo,
        query: "calculator total",
        limit: 5,
        filters: { projectRoots: [repo, scratch] },
      },
    },
    {
      name: "search-v2--error",
      request: {
        cmd: "search-v2",
        projectRoot: repo,
        query: "calculator total",
      },
    },

    // Read verbs: graph.*
    graph("graph.resolve", { target: "add" }),
    {
      ...graph("graph.resolve", { target: "add" }),
      name: "graph.resolve--error",
      request: {
        cmd: "graph.resolve",
        projectRoot: path.join(repo, "missing"),
        target: "add",
      },
    },
    graph("graph.tests", { symbols: ["add", "multiply"], depth: 2 }),
    { name: "graph.tests--error", request: { cmd: "graph.tests", ...scope } },
    graph("graph.dependents", { symbols: ["add"], detailed: true }),
    {
      name: "graph.dependents--error",
      request: { cmd: "graph.dependents", ...scope, symbols: [] },
    },
    graph("graph.trace", { target: "computeTotal", hops: 2 }),
    { name: "graph.trace--error", request: { cmd: "graph.trace", ...scope } },
    graph("graph.peek", { target: "Calculator", depth: 1, includeTests: true }),
    { name: "graph.peek--error", request: { cmd: "graph.peek", ...scope } },
    graph("graph.dead", { target: "unusedHelper" }),
    { name: "graph.dead--error", request: { cmd: "graph.dead", ...scope } },
    graph("graph.neighbors", {
      symbol: "runApp",
      direction: "callees",
      maxHops: 2,
    }),
    {
      name: "graph.neighbors--error",
      request: {
        cmd: "graph.neighbors",
        ...scope,
        symbol: "runApp",
        direction: "sideways",
      },
    },
    graph("graph.paths", {
      from: "runApp",
      to: "add",
      direction: "callees",
      maxHops: 4,
    }),
    {
      name: "graph.paths--error",
      request: { cmd: "graph.paths", ...scope, from: "runApp" },
    },
    graph("graph.subgraph", { files: ["src/app.ts", "src/math.ts"] }),
    {
      name: "graph.subgraph--error",
      request: { cmd: "graph.subgraph", ...scope, files: ["../outside.ts"] },
    },
    graph("graph.risk", { symbols: ["add", "formatResult"] }),
    { name: "graph.risk--error", request: { cmd: "graph.risk", ...scope } },
    graph("graph.audit", { top: 5 }),
    {
      name: "graph.audit--error",
      request: {
        cmd: "graph.audit",
        projectRoot: repo,
        inPrefixes: ["../outside"],
      },
    },

    // Read verbs: rows.*
    {
      name: "rows.symbols",
      request: { cmd: "rows.symbols", projectRoot: repo, limit: 50 },
    },
    {
      name: "rows.symbols--pattern",
      request: {
        cmd: "rows.symbols",
        projectRoot: repo,
        pathPrefix: "src",
        pattern: "Result",
        limit: 10,
      },
    },
    {
      name: "rows.symbols--error",
      request: { cmd: "rows.symbols", projectRoot: path.join(repo, "missing") },
    },
    {
      name: "rows.project",
      request: { cmd: "rows.project", projectRoot: repo },
    },
    { name: "rows.project--error", request: { cmd: "rows.project" } },
    {
      name: "rows.locate",
      request: {
        cmd: "rows.locate",
        projectRoot: repo,
        select: ["path", "start_line", "end_line", "defined_symbols"],
        matches: [
          { kind: "definedSymbol", symbol: "mean" },
          { kind: "path", path: "swift/Greeter.swift" },
          { kind: "contentLike", value: "%formatResult%" },
        ],
        limit: 20,
      },
    },
    {
      name: "rows.locate--error",
      request: {
        cmd: "rows.locate",
        projectRoot: repo,
        select: ["path"],
        matches: [{ kind: "bogus" }],
      },
    },
    {
      name: "rows.skeleton",
      request: { cmd: "rows.skeleton", projectRoot: repo, path: "src/math.ts" },
    },
    {
      name: "rows.skeleton--symbol",
      request: {
        cmd: "rows.skeleton",
        projectRoot: repo,
        symbol: "Calculator",
      },
    },
    {
      name: "rows.skeleton--not-found",
      request: {
        cmd: "rows.skeleton",
        projectRoot: repo,
        symbol: "NoSuchSymbol",
      },
    },
    {
      name: "rows.skeleton--error",
      request: {
        cmd: "rows.skeleton",
        projectRoot: repo,
        path: "../outside.ts",
      },
    },

    // Read verbs: vector.*
    {
      name: "vector.similar",
      request: {
        cmd: "vector.similar",
        projectRoot: repo,
        absPath: path.join(repo, "src/math.ts"),
        symbol: "add",
        limit: 5,
      },
    },
    {
      name: "vector.similar--not-found",
      request: {
        cmd: "vector.similar",
        projectRoot: repo,
        absPath: path.join(repo, "src/none.ts"),
      },
    },
    {
      name: "vector.similar--error",
      request: {
        cmd: "vector.similar",
        projectRoot: repo,
        absPath: path.join(path.dirname(repo), "outside.ts"),
      },
    },
    {
      name: "vector.surprises",
      request: {
        cmd: "vector.surprises",
        projectRoot: repo,
        options: {},
        top: 5,
      },
    },
    {
      name: "vector.surprises--error",
      request: {
        cmd: "vector.surprises",
        projectRoot: path.join(repo, "missing"),
      },
    },

    // Document search (the existing-index-only MCP bridge).
    {
      name: "documents.status",
      request: {
        cmd: "documents.status",
        ...docContext,
        generation: "<generation>",
        paths: [path.join(repo, "README.md"), path.join(repo, "docs/guide.md")],
      },
    },
    {
      name: "documents.status--error",
      request: {
        cmd: "documents.status",
        ...docContext,
        generation: "<generation>",
        paths: ["README.md"],
      },
    },
    {
      name: "documents.search",
      request: {
        cmd: "documents.search",
        ...docContext,
        generation: "<generation>",
        query: "how do I add numbers",
        prefixes: [repo],
      },
    },
    {
      name: "documents.search--error",
      request: {
        cmd: "documents.search",
        ...docContext,
        contractVersion: 99,
        query: "x",
        prefixes: [repo],
      },
    },

    // Store maintenance.
    { name: "fts-build--exists", request: { cmd: "fts-build" } },
    { name: "optimize", request: { cmd: "optimize" } },

    // LLM-backed commands, recorded with no model configured.
    {
      name: "summarize",
      request: { cmd: "summarize", root: repo, limit: 5 },
      note: "generateSummaries is a no-op stub",
    },
    { name: "summarize--error", request: { cmd: "summarize" } },
    {
      name: "review",
      request: { cmd: "review", root: repo, commitRef: "HEAD" },
      note: "answers before the review runs; with the LLM off the review only logs an error",
    },
    { name: "review--error", request: { cmd: "review" } },
    {
      name: "llm-status",
      request: { cmd: "llm-status" },
      note: "no model configured",
    },
    {
      name: "llm-start",
      request: { cmd: "llm-start" },
      note: "no model configured: the LLM is disabled",
    },
    {
      name: "llm-stop",
      request: { cmd: "llm-stop" },
      note: "no model configured",
    },

    // Rebuilds.
    {
      name: "index--reset",
      request: { cmd: "index", root: repo, reset: true },
    },
    { name: "__settle", request: {} },
    {
      name: "repair--error",
      request: { cmd: "repair" },
      note: "the legacy repair protocol always refuses",
    },
    { name: "repair-v2--error", request: { cmd: "repair-v2", protocol: 0 } },
    { name: "repair-v2", request: { cmd: "repair-v2", protocol: 1 } },
    { name: "__settle", request: {} },
    { name: "fts-build--after-rebuild", request: { cmd: "fts-build" } },

    // Remove the second project.
    { name: "remove", request: { cmd: "remove", root: scratch } },
    { name: "remove--error", request: { cmd: "remove" } },

    // Paused (read-only) service.
    { name: "pause", request: { cmd: "pause", reason: "ipc-fixture" } },
    {
      name: "graph.resolve--paused",
      request: {
        cmd: "graph.resolve",
        projectRoot: repo,
        inPrefixes: [],
        excludePrefixes: [],
        target: "add",
      },
    },
    {
      name: "rows.project--paused",
      request: { cmd: "rows.project", projectRoot: repo },
    },
    { name: "status--paused", request: { cmd: "status" } },
  ];
}

main().catch((err) => {
  console.error(err instanceof Error ? (err.stack ?? err.message) : err);
  process.exit(1);
});
