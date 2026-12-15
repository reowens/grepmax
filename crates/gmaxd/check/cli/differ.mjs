#!/usr/bin/env node
// The client acceptance harness: runs each case through Node's CLI
// (dist/bin.js, built from this checkout) and through the Rust binary called
// as `gmax`, on a scratch home, with the daemon down and then up, and
// compares stdout, stderr and the exit code byte for byte.
//
//   node crates/gmaxd/check/cli/differ.mjs --rust <gmaxd> --out <dir> [--only <substring>]
//
// The scratch store is a copy of the IPC fixture store
// (scripts/record-ipc-fixtures.ts, /tmp/gmax-ipc-contract): its projects and
// rows name /tmp/gmax-ipc-contract/{repo,scratch}, which are only read. The
// daemon is the Rust one (`gmaxd serve`), as on the P3.
import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";

const args = Object.fromEntries(
  process.argv.slice(2).reduce((acc, a, i, all) => {
    if (a.startsWith("--")) acc.push([a.slice(2), all[i + 1]]);
    return acc;
  }, []),
);
const GMAX = path.resolve(new URL("../../../..", import.meta.url).pathname);
const RUST = path.resolve(args.rust ?? "");
const OUT = path.resolve(args.out ?? "");
const FIXTURE = "/tmp/gmax-ipc-contract";
const ORT_LIB = `${process.env.HOME}/.local/lib/node_modules/grepmax/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1`;
if (!fs.existsSync(RUST) || !args.out) {
  console.error("usage: differ.mjs --rust <gmaxd> --out <dir> [--only <s>]");
  process.exit(2);
}
const NODE_ENTRY = path.join(GMAX, "dist", "bin.js");
const VERSION = JSON.parse(fs.readFileSync(path.join(GMAX, "package.json"), "utf8")).version;

// --- Scratch home -----------------------------------------------------------

fs.rmSync(OUT, { recursive: true, force: true });
const home = path.join(OUT, "home");
const data = path.join(OUT, "data");
const neutral = path.join(OUT, "neutral");
const bin = path.join(OUT, "bin");
for (const d of [home, path.join(home, ".gmax"), neutral, bin]) fs.mkdirSync(d, { recursive: true });
fs.cpSync(path.join(FIXTURE, "data"), data, { recursive: true });
for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(data, f), { force: true });
fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(home, ".gmax", "models"));
fs.symlinkSync(RUST, path.join(bin, "gmax"));
const repo = path.join(FIXTURE, "repo");

const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(GMAX_|VITEST|NODE_ENV|COLUMNS)/.test(k)));
Object.assign(env, {
  HOME: home,
  GMAX_HOME: data,
  GMAX_EMBED_MODE: "cpu",
  GMAX_WORKER_THREADS: "1",
  GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
  GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
  GMAX_LLM_PORT: "9",
  GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
  GMAX_NODE_ENTRY: NODE_ENTRY,
  GMAX_PACKAGE_ROOT: GMAX,
});

// --- Cases ------------------------------------------------------------------

const help = [
  ["--help"], ["help"], ["-h"], ["-V"], ["--version"],
  ["list", "--help"], ["status", "--help"], ["project", "--help"], ["help-agent", "--help"],
  ["help", "status"], ["help", "project"], ["help", "nope"], ["llm", "--help"], ["llm"], ["help", "llm"],
  ["search", "--help"], ["trace", "--help"], ["mcp", "--help"], ["watch", "--help"], ["config", "--help"],
];
const errors = [
  ["list", "--agnt"], ["list", "--all", "extra"], ["project", "a", "b"], ["project", "--root"],
  ["status", "--cwd"], ["help-agent", "extra"], ["list", "--al"], ["llm", "nope"],
];
// Node leaves this error uncaught and prints its stack, which no port
// reproduces: stdout, the exit code and the `Error:` line are compared.
const UNCAUGHT = [["status", "--cwd", "x"], ["list"], ["list", "--all"]];
const uncaughtIn = (edge, argv) => UNCAUGHT.some((u) => u.join(" ") === argv.join(" ")) && (edge === "broken-registry" || argv[0] === "status");
const commands = [
  ["help-agent"], ["list"], ["list", "--all"],
  ["diff"], ["diff", "HEAD~1", "--stat", "x", "y"], ["diff", "--help"], ["recent"], ["recent", "--since", "1d", "z"], ["recent", "-h"],
  ["status"], ["status", "--agent"], ["status", "--json"],
  ["status", "--current"], ["status", "--current", "--json"], ["status", "--current", "--cwd", repo, "--json"],
  ["project"], ["project", "--agent"], ["project", "--root", "repo"], ["project", "--root", "scratch", "--agent"],
  ["project", "--root", "nope"], ["project", "--root", repo, "--agent"],
  ["--store", path.join(FIXTURE, "scratch"), "project", "--agent"],
];
const cases = [];
for (const daemon of ["down", "up"]) {
  for (const cwd of [repo, neutral]) {
    const set = daemon === "down" ? [...help, ...errors, ...UNCAUGHT, ...commands] : commands;
    for (const argv of set) cases.push({ daemon, cwd, argv });
  }
}

// Edge states, set up on the scratch home after the daemon stops and undone
// after their cases: store routing (with GMAX_HOME unset, so `selectHome`
// runs), an offline secondary store, a legacy per-project index, a broken
// registry.
const storesFile = path.join(home, ".gmax", "stores.json");
const registry = path.join(data, "projects.json");
const writeStores = (stores) => fs.writeFileSync(storesFile, JSON.stringify({ stores }));
const EDGES = [
  {
    name: "routed",
    unsetHome: true,
    // `status` skips store routing, reads the empty primary home and creates
    // its table there; each run starts without it.
    beforeEach: () => fs.rmSync(path.join(home, ".gmax", "lancedb"), { recursive: true, force: true }),
    setup: () => writeStores([
      { prefix: FIXTURE, home: data },
      { prefix: neutral, home: "/Volumes/gmax-differ-absent/store" },
    ]),
    teardown: () => fs.rmSync(storesFile, { force: true }),
    runs: [
      [repo, ["list"]], [repo, ["list", "--all"]], [repo, ["project", "--agent"]], [repo, ["status", "--agent"]],
      [repo, ["status", "--json"]], [neutral, ["list"]], [neutral, ["project"]], [neutral, ["status"]],
      [neutral, ["status", "--current", "--json"]], [repo, ["status", "--current"]],
    ],
  },
  {
    name: "stores",
    setup: () => writeStores([
      { prefix: "/Volumes/gmax-differ-absent/code", home: "/Volumes/gmax-differ-absent/store" },
      { prefix: path.join(OUT, "elsewhere"), home: path.join(OUT, "uninitialized") },
      { prefix: path.join(FIXTURE, "scratch"), home: data },
    ]),
    teardown: () => fs.rmSync(storesFile, { force: true }),
    runs: [[neutral, ["status"]], [neutral, ["status", "--agent"]], [neutral, ["status", "--json"]]],
  },
  {
    name: "legacy",
    setup: () => fs.mkdirSync(path.join(neutral, ".gmax", "lancedb"), { recursive: true }),
    teardown: () => fs.rmSync(path.join(neutral, ".gmax"), { recursive: true, force: true }),
    runs: [[neutral, ["list"]], [neutral, ["help-agent"]], [neutral, ["--help"]]],
  },
  {
    name: "broken-registry",
    setup: () => {
      fs.copyFileSync(registry, `${registry}.differ`);
      fs.writeFileSync(registry, "{");
    },
    teardown: () => fs.renameSync(`${registry}.differ`, registry),
    runs: [[repo, ["list"]], [repo, ["list", "--all"]], [repo, ["project"]], [repo, ["project", "--root", "repo"]], [repo, ["status", "--current", "--json"]]],
  },
];

// --- Running ----------------------------------------------------------------

const NORMALIZE = [
  [/"at":\d+(\.\d+)?/g, '"at":<now>'],
  [/"since":\d+(\.\d+)?/g, '"since":<since>'],
];
function normalize(s) {
  return NORMALIZE.reduce((t, [re, to]) => t.replace(re, to), s);
}

function run(which, c) {
  const command = which === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = which === "node" ? [NODE_ENTRY, ...c.argv] : c.argv;
  const runEnv = { ...env };
  if (c.unsetHome) delete runEnv.GMAX_HOME;
  const r = spawnSync(command, argv, { cwd: c.cwd, env: runEnv, encoding: "utf8", timeout: 60_000 });
  return { stdout: normalize(r.stdout ?? ""), stderr: normalize(r.stderr ?? ""), code: r.status, signal: r.signal };
}

function ping(socket) {
  return new Promise((resolve) => {
    const s = net.createConnection({ path: socket });
    let buf = "";
    const done = (v) => {
      s.destroy();
      resolve(v);
    };
    s.setTimeout(2000, () => done(null));
    s.on("connect", () => s.write('{"cmd":"ping"}\n'));
    s.on("data", (d) => {
      buf += d;
      const nl = buf.indexOf("\n");
      if (nl >= 0) done(JSON.parse(buf.slice(0, nl)));
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon() {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(
    RUST,
    [
      "serve", "--store", path.join(data, "lancedb"), "--socket", path.join(data, "daemon.sock"),
      "--models", path.join(home, ".gmax", "models"), "--ort-lib", ORT_LIB,
      "--meta", path.join(data, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", VERSION,
    ],
    { cwd: OUT, env, stdio: ["ignore", log, log] },
  );
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    const r = await ping(path.join(data, "daemon.sock"));
    if (r?.ok && r.ready !== false) return child;
    await new Promise((res) => setTimeout(res, 250));
  }
  child.kill("SIGTERM");
  throw new Error(`daemon did not become ready; see ${path.join(OUT, "daemon.log")}`);
}

async function stopDaemon(child) {
  if (!child) return;
  const exited = new Promise((res) => child.once("exit", res));
  child.kill("SIGTERM");
  await Promise.race([exited, new Promise((res) => setTimeout(res, 20_000))]);
}

const results = [];
function compare(c, label, edge, beforeEach) {
  if (args.only && !label.includes(args.only)) return;
  beforeEach?.();
  const node = run("node", c);
  beforeEach?.();
  const rust = run("rust", c);
  const uncaught = uncaughtIn(edge, c.argv);
  const stderrSame = uncaught
    ? rust.stderr.split("\n").filter(Boolean).every((line) => node.stderr.split("\n").includes(line))
    : node.stderr === rust.stderr;
  const same = node.stdout === rust.stdout && stderrSame && node.code === rust.code;
  results.push({ label, same, node, rust });
  console.log(`${same ? "same" : "DIFF"}  ${label}${same ? "" : `  (exit node=${node.code} rust=${rust.code})`}`);
}
let daemon = null;
try {
  for (const state of ["down", "up"]) {
    if (state === "up") daemon = await startDaemon();
    for (const c of cases.filter((x) => x.daemon === state)) {
      compare(c, `[daemon ${state}] (${c.cwd === repo ? "repo" : "neutral"}) gmax ${c.argv.join(" ")}`);
    }
  }
} finally {
  await stopDaemon(daemon);
}
for (const edge of EDGES) {
  edge.setup();
  try {
    for (const [cwd, argv] of edge.runs) {
      compare(
        { cwd, argv, unsetHome: edge.unsetHome },
        `[${edge.name}] (${cwd === repo ? "repo" : "neutral"}) gmax ${argv.join(" ")}`,
        edge.name,
        edge.beforeEach,
      );
    }
  } finally {
    edge.teardown();
  }
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
const diff = results.filter((r) => !r.same).length;
console.log(`\n${results.length - diff} of ${results.length} cases byte-equal; results in ${path.join(OUT, "results.json")}`);
process.exit(diff ? 1 : 0);
