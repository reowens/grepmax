#!/usr/bin/env node
// R6-4c acceptance: each read command through Node's CLI (dist/bin.js, built
// from this checkout) and through the Rust binary called as `gmax`, compared
// byte for byte on stdout, stderr and the exit code.
//
//   node crates/gmaxd/check/cli/read/read.mjs --rust <gmaxd> --out <dir> [--only <substring>] [--live 1]
//
// Scratch phases (a copy of /tmp/gmax-ipc-contract, as differ.mjs makes it):
//   down    no daemon, autostart off so nothing starts one
//   up      the Rust daemon (`gmaxd serve`) on the scratch home
//   bypass  the daemon up and GMAX_NO_DAEMON=1
// `--live <project root>` adds read-only cases against the live daemon on the
// real home for that registered project; it refuses to run unless the
// daemon answers ready, so no case can fall back to opening the live store.
// Node runs each live case twice: a case where Node differs from itself is
// reported as unstable rather than compared.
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
const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const RUST = path.resolve(args.rust ?? "");
const OUT = path.resolve(args.out ?? "");
const FIXTURE = "/tmp/gmax-ipc-contract";
const ORT_LIB = `${process.env.HOME}/.local/lib/node_modules/grepmax/node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1`;
const LIVE_ROOT = args.live ? path.resolve(args.live) : "";
if (!fs.existsSync(RUST) || !args.out) {
  console.error("usage: read.mjs --rust <gmaxd> --out <dir> [--only <s>] [--live <project root>]");
  process.exit(2);
}
const NODE_ENTRY = path.join(GMAX, "dist", "bin.js");
const VERSION = JSON.parse(fs.readFileSync(path.join(GMAX, "package.json"), "utf8")).version;
const REAL_HOME = process.env.HOME;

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

const baseEnv = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(GMAX_|VITEST|NODE_ENV|COLUMNS|NO_COLOR|FORCE_COLOR)/.test(k)));
const env = {
  ...baseEnv,
  HOME: home,
  GMAX_HOME: data,
  GMAX_EMBED_MODE: "cpu",
  GMAX_WORKER_THREADS: "1",
  GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
  GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
  GMAX_LLM_PORT: "9",
  GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
  GMAX_NODE_ENTRY: NODE_ENTRY,
};

// --- Cases ------------------------------------------------------------------

// Each entry: argv after `gmax`. Run from the fixture repo unless `cwd` says.
const searchCases = [
  ["search", "add two numbers"],
  ["add two numbers"],
  ["search", "add two numbers", "--agent"],
  ["search", "multiply", "-m", "3", "--agent"],
  ["search", "calculator total", "--scores"],
  ["search", "calculator total", "--compact"],
  ["search", "calculator total", "--compact", "--plain"],
  ["search", "format result", "-c"],
  ["search", "format result", "--per-file", "1"],
  ["search", "format result", "--per-file", "0"],
  ["search", "format result", "--per-file", "x"],
  ["search", "computeTotal", "--symbol"],
  ["search", "computeTotal", "--symbol", "--agent"],
  ["search", "multiply", "--imports"],
  ["search", "multiply", "--imports", "--agent"],
  ["search", "multiply", "--explain", "--plain"],
  ["search", "multiply", "--explain", "--agent"],
  ["search", "multiply", "--context-for-llm"],
  ["search", "multiply", "--context-for-llm", "--budget", "40"],
  ["search", "math", "--skeleton"],
  ["search", "math", "--min-score", "0.9"],
  ["search", "math", "--min-score", "2"],
  ["search", "math", "--min-score", "2", "--agent"],
  ["search", "math", "--name", "^add$"],
  ["search", "math", "--name", "("],
  ["search", "math", "--lang", "py"],
  ["search", "math", "--role", "DEFINITION", "--agent"],
  ["search", "math", "--file", "math.ts", "--agent"],
  ["search", "math", "src"],
  ["search", "math", "src", "--agent"],
  ["search", "math", "--in", "src", "--in", "tests", "--agent"],
  ["search", "math", "--in", "src,tests", "--exclude", "tests", "--agent"],
  ["search", "math", "src", "--in", "tests"],
  ["search", "math", "--in", "../outside"],
  ["search", "math", "--seed-file", "src/math.ts", "--agent"],
  ["search", "math", "--seed-symbol", "add,multiply", "--agent"],
  ["search", "history guide", "--history", "--agent"],
  ["search", "math", "--all-projects", "--agent"],
  ["search", "math", "--all-projects"],
  ["search", "math", "--projects", "repo,scratch", "--plain"],
  ["search", "math", "--projects", "nope"],
  ["search", "math", "--all-projects", "--exclude-projects", "scratch,nope", "--agent"],
  ["search", "math", "--all-projects", "--skeleton"],
  ["search", "math", "--all-projects", "--root", "repo"],
  ["search", "math", "--root", "scratch", "--agent"],
  ["search", "math", "--root", "nope"],
  ["search", "zzqx unmatched words", "--agent"],
  ["search", "math", "-C", "2", "--agent"],
  { cwd: "neutral", argv: ["search", "math"] },
  { cwd: "neutral", argv: ["search", "math", "--root", repo, "--compact"] },
];
const peekCases = [
  ["peek", "add"], ["peek", "add", "--agent"], ["peek", "multiply"], ["peek", "multiply", "--agent"],
  ["peek", "Calculator"], ["peek", "Calculator", "--agent"], ["peek", "computeTotal", "-d", "2"],
  ["peek", "add", "-d", "3", "--agent"], ["peek", "add", "--no-tests"], ["peek", "add", "--no-tests", "--agent"],
  ["peek", "nope"], ["peek", "nope", "--agent"], ["peek", "add", "--in", "src", "--agent"],
  ["peek", "add", "--exclude", "tests", "--agent"], ["peek", "add", "--in", "../x"],
  ["peek", "add", "--root", "scratch"], ["peek", "add", "--root", "nope"],
  ["peek", "formatResult", "-d", "x", "--agent"],
  { cwd: "neutral", argv: ["peek", "add"] },
  { cwd: "neutral", argv: ["peek", "add", "--root", repo, "--agent"] },
];
const traceCases = [
  ["trace", "add"], ["trace", "add", "--agent"], ["trace", "multiply", "-d", "2"], ["trace", "multiply", "-d", "3", "--agent"],
  ["trace", "computeTotal"], ["trace", "computeTotal", "--agent"], ["trace", "nope"], ["trace", "nope", "--agent"],
  ["trace", "add", "--in", "src", "--agent"], ["trace", "add", "--exclude", "tests"], ["trace", "add", "--root", "nope"],
  ["trace", "Calculator", "--agent"], ["trace", "runApp"],
];
const impactCases = [
  ["impact", "add"], ["impact", "add", "--agent"], ["impact", "multiply", "-d", "2"], ["impact", "multiply", "-d", "2", "--agent"],
  ["impact", "src/math.ts"], ["impact", "src/math.ts", "--agent"], ["impact", "nope"], ["impact", "nope", "--agent"],
  ["impact", "add", "--in", "src"], ["impact", "add", "--exclude", "tests", "--agent"], ["impact", "add", "--root", "nope"],
  ["impact", "formatResult"], ["impact", "Calculator", "--agent"],
];
const ALL = { search: searchCases, peek: peekCases, trace: traceCases, impact: impactCases };
const which = (args.commands ?? Object.keys(ALL).join(",")).split(",");
const scratchCases = which.flatMap((k) => ALL[k] ?? []).map((c) => (Array.isArray(c) ? { cwd: "repo", argv: c } : c));

// Read-only cases on the live daemon. Kept to the daemon-answered paths.
const liveCases = [
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--agent"],
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--plain"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--compact", "-m", "8"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--agent", "--in", "packages/api"],
  ["peek", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["peek", "createDb", "--root", LIVE_ROOT],
  ["trace", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["trace", "createDb", "--root", LIVE_ROOT],
  ["impact", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["impact", "createDb", "--root", LIVE_ROOT],
].filter((argv) => which.includes(argv[0]));

// --- Running ----------------------------------------------------------------

function run(binary, c, runEnv) {
  const command = binary === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = binary === "node" ? [NODE_ENTRY, ...c.argv] : c.argv;
  const cwd = c.cwd === "repo" ? repo : c.cwd === "neutral" ? neutral : c.cwd;
  const r = spawnSync(command, argv, { cwd, env: runEnv, encoding: "utf8", timeout: 120_000 });
  return { stdout: r.stdout ?? "", stderr: r.stderr ?? "", code: r.status, signal: r.signal };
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
function label(phase, c) {
  return `[${phase}] (${c.cwd === "repo" ? "repo" : c.cwd === "neutral" ? "neutral" : "live"}) gmax ${c.argv.join(" ")}`;
}
function compare(phase, c, runEnv, opts = {}) {
  const name = label(phase, c);
  if (args.only && !name.includes(args.only)) return;
  const node = run("node", c, runEnv);
  if (opts.twice) {
    const again = run("node", c, runEnv);
    if (again.stdout !== node.stdout || again.stderr !== node.stderr || again.code !== node.code) {
      results.push({ label: name, same: null, node, again });
      console.log(`UNSTABLE  ${name}  (Node differs from itself)`);
      return;
    }
  }
  const rust = run("rust", c, runEnv);
  const same = node.stdout === rust.stdout && node.stderr === rust.stderr && node.code === rust.code;
  results.push({ label: name, same, node, rust });
  console.log(`${same ? "same" : "DIFF"}  ${name}${same ? "" : `  (exit node=${node.code} rust=${rust.code})`}`);
}

const socket = path.join(data, "daemon.sock");
let daemon = null;
try {
  for (const c of scratchCases) compare("down", c, { ...env, GMAX_NO_AUTOSTART: "1" });
  if (fs.existsSync(socket) || fs.existsSync(path.join(data, "daemon.pid"))) {
    throw new Error("a daemon started during the down phase");
  }
  daemon = await startDaemon();
  for (const c of scratchCases) compare("up", c, env);
  for (const c of scratchCases) compare("bypass", c, { ...env, GMAX_NO_DAEMON: "1" });
} finally {
  await stopDaemon(daemon);
}

if (args.live && liveCases.length) {
  const liveSocket = path.join(REAL_HOME, ".gmax", "daemon.sock");
  const r = await ping(liveSocket);
  if (!r?.ok || r.ready === false) {
    console.error(`live daemon not ready at ${liveSocket}; live cases skipped`);
    process.exitCode = 1;
  } else {
    const liveEnv = { ...baseEnv, HOME: REAL_HOME, GMAX_NODE_ENTRY: NODE_ENTRY };
    for (const argv of liveCases) compare("live", { cwd: neutral, argv }, liveEnv, { twice: true });
  }
}

fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
const unstable = results.filter((r) => r.same === null).length;
const diff = results.filter((r) => r.same === false).length;
console.log(`\n${results.length - diff - unstable} of ${results.length} cases byte-equal, ${diff} differ, ${unstable} unstable; results in ${path.join(OUT, "results.json")}`);
process.exit(diff ? 1 : 0);
