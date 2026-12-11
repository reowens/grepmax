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
// Node's ensureSetup creates and downloads these on its first run; linked,
// neither side prints that one-time setup.
for (const d of ["models", "grammars"]) fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", d), path.join(home, ".gmax", d));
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
  ["search", "math", "--projects", "repo,nope", "--agent"],
  ["search", "math", "-m", "x", "--agent"],
  ["search", "math", "-m", "1"],
  ["search", "math", "--min-score", "abc", "--agent"],
  ["search", "math", "--name", "(?<=a)dd", "--agent"],
  ["search", "computeTotal", "--symbol", "--plain"],
  ["search", "multiply", "--imports", "--plain"],
  ["search", "multiply", "--context-for-llm", "--budget", "0"],
  ["search", "math", "--exclude", "tests"],
  ["search", "math", "--skeleton", "-m", "1"],
  ["search", "math", "--per-file", "2", "--agent"],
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
  ["trace", "add", "--inbound"], ["trace", "add", "--inbound", "--agent"], ["trace", "add", "--inbound", "--no-snippets"],
  ["trace", "add", "--inbound", "--no-snippets", "--agent"], ["trace", "multiply", "--inbound", "-d", "2"],
  ["trace", "multiply", "--inbound", "-d", "3", "--agent"], ["trace", "add", "--inbound", "--limit", "1"],
  ["trace", "add", "--inbound", "--limit", "1", "--agent"], ["trace", "add", "--inbound", "--limit", "x", "--agent"],
  ["trace", "add", "--inbound", "--limit", "0"], ["trace", "add", "--inbound", "--limit", "99", "--agent"],
  ["trace", "nope", "--inbound"], ["trace", "nope", "--inbound", "--agent"], ["trace", "Calculator", "--inbound"],
  ["trace", "add", "--raw", "--agent"], ["trace", "multiply", "-d", "3", "--raw", "--agent"], ["trace", "add", "--raw"],
  ["trace", "add", "-d", "x"], ["trace", "add", "-d", "x", "--agent"], ["trace", "add", "-d", "0", "--agent"],
  ["trace", "add", "-d", "9", "--agent"], ["trace", "add", "--in", "../x"], ["trace", "add", "--in", "../x", "--agent"],
  ["trace", "add", "--root", "scratch", "--agent"], ["trace", "formatResult", "--agent"], ["trace", "formatResult"],
  { cwd: "neutral", argv: ["trace", "add", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["trace", "add", "--root", repo, "--inbound"] },
  ["trace", "add", "--in", "src", "--in", "tests", "--agent"], ["trace", "add", "--in", "src", "--exclude", "tests", "--inbound"],
];
const impactCases = [
  ["impact", "add"], ["impact", "add", "--agent"], ["impact", "multiply", "-d", "2"], ["impact", "multiply", "-d", "2", "--agent"],
  ["impact", "src/math.ts"], ["impact", "src/math.ts", "--agent"], ["impact", "nope"], ["impact", "nope", "--agent"],
  ["impact", "add", "--in", "src"], ["impact", "add", "--exclude", "tests", "--agent"], ["impact", "add", "--root", "nope"],
  ["impact", "formatResult"], ["impact", "Calculator", "--agent"],
  ["impact", "add", "--no-tests"], ["impact", "add", "--no-tests", "--agent"], ["impact", "src/math.ts", "--no-tests"],
  ["impact", "src/math.ts", "--no-tests", "--agent"], ["impact", "add", "--rollup"], ["impact", "add", "--rollup", "--agent"],
  ["impact", "add", "--rollup", "--no-tests", "--agent"], ["impact", "src/math.ts", "--flat"], ["impact", "src/math.ts", "--rollup", "--agent"],
  ["impact", "src/math.ts", "--rollup", "--flat", "--agent"], ["impact", "src/math.ts", "--top", "1"], ["impact", "src/math.ts", "--top", "x"],
  ["impact", "src/math.ts", "--top", "0", "--agent", "--rollup"], ["impact", "src/math.ts", "--top", "500"], ["impact", "./src/../src/math.ts"],
  ["impact", "/tmp/gmax-ipc-contract/repo/src/math.ts", "--agent"], ["impact", "src/nope.ts"], ["impact", "src/nope.ts", "--agent"],
  ["impact", "add", "-d", "x"], ["impact", "add", "-d", "0", "--agent"], ["impact", "add", "-d", "9", "--agent"],
  ["impact", "add", "--in", "../x"], ["impact", "add", "--root", "scratch", "--agent"], ["impact", "computeTotal", "-d", "3"],
  ["impact", "multiply", "--in", "tests", "--agent"], ["impact", "README.md"],
  { cwd: "neutral", argv: ["impact", "add", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["impact", "src/math.ts", "--root", repo] },
  ["impact", "add", "--in", "src", "--in", "tests", "--agent"], ["impact", "add", "--in", "src", "--exclude", "tests"],
  ["impact", "src/math.ts", "--in", "tests"], ["impact", "add", "--in", "src", "--rollup", "--agent"],
];
const deadCases = [
  ["dead", "add"], ["dead", "add", "--agent"], ["dead", "multiply"], ["dead", "multiply", "--agent"],
  ["dead", "computeTotal"], ["dead", "computeTotal", "--agent"], ["dead", "formatResult"], ["dead", "formatResult", "--agent"],
  ["dead", "runApp"], ["dead", "runApp", "--agent"], ["dead", "Calculator", "--agent"],
  ["dead", "nope"], ["dead", "nope", "--agent"], ["dead", "add", "--in", "src", "--agent"], ["dead", "add", "--in", "tests"],
  ["dead", "add", "--exclude", "tests", "--agent"], ["dead", "add", "--in", "../x"], ["dead", "add", "--root", "scratch"],
  ["dead", "add", "--root", "nope"], ["dead"],
  { cwd: "neutral", argv: ["dead", "add"] },
  { cwd: "neutral", argv: ["dead", "add", "--root", repo, "--agent"] },
];
const auditCases = [
  ["audit"], ["audit", "--agent"], ["audit", "--top", "2"], ["audit", "--top", "2", "--agent"], ["audit", "--top", "0", "--agent"],
  ["audit", "--top", "x", "--agent"], ["audit", "--top", "-3", "--agent"], ["audit", "--top", "1000", "--agent"],
  ["audit", "--in", "src"], ["audit", "--in", "src", "--agent"], ["audit", "--exclude", "tests", "--agent"],
  ["audit", "--in", "nothing-here"], ["audit", "--in", "nothing-here", "--agent"], ["audit", "--in", "../x"],
  ["audit", "--root", "scratch"], ["audit", "--root", "scratch", "--agent"], ["audit", "--root", "nope"],
  { cwd: "neutral", argv: ["audit"] },
  { cwd: "neutral", argv: ["audit", "--root", repo, "--agent"] },
];
const extractCases = [
  ["extract", "add"], ["extract", "add", "--agent"], ["extract", "Calculator"], ["extract", "Calculator", "--agent"],
  ["extract", "multiply", "--imports"], ["extract", "multiply", "--imports", "--agent"], ["extract", "runApp", "--imports"],
  ["extract", "runApp", "--imports", "--agent"], ["extract", "add", "--no-tests"], ["extract", "add", "--no-tests", "--agent"],
  ["extract", "mean"], ["extract", "mean", "--agent", "--imports"], ["extract", "greet"], ["extract", "greet", "--agent"],
  ["extract", "nope"], ["extract", "nope", "--agent"], ["extract", "add", "--in", "src", "--agent"],
  ["extract", "add", "--in", "tests"], ["extract", "add", "--in", "tests", "--agent"], ["extract", "add", "--exclude", "src", "--agent"],
  ["extract", "add", "--exclude", "tests"], ["extract", "add", "--in", "src", "--in", "py"], ["extract", "add", "--in", "../x"],
  ["extract", "add", "--in", "../x", "--agent"], ["extract", "add", "--root", "scratch"], ["extract", "add", "--root", "nope"],
  ["extract", "formatResult", "--agent"], ["extract", "unusedHelper"],
  { cwd: "neutral", argv: ["extract", "add"] },
  { cwd: "neutral", argv: ["extract", "add", "--root", repo, "--agent"] },
];
const similarCases = [
  ["similar", "add"], ["similar", "add", "--agent"], ["similar", "multiply", "-m", "2"], ["similar", "multiply", "-m", "2", "--agent"],
  ["similar", "add", "-m", "x"], ["similar", "nope", "-m", "x"], ["similar", "add", "-m", "0", "--agent"], ["similar", "add", "-m", "99", "--agent"],
  ["similar", "add", "--threshold", "0.5", "--agent"], ["similar", "add", "--threshold", "x", "--agent"], ["similar", "add", "--threshold", "2"],
  ["similar", "src/math.ts"], ["similar", "src/math.ts", "--agent"], ["similar", "math.ts"], ["similar", "math.ts", "--agent"],
  ["similar", "../outside.ts"], ["similar", "nope"], ["similar", "nope", "--agent"],
  ["similar", "add", "--in", "src", "--agent"], ["similar", "add", "--exclude", "tests", "--agent"], ["similar", "add", "--in", "../x"],
  ["similar", "add", "--root", "scratch"], ["similar", "add", "--root", "nope"], ["similar", "Calculator"],
  { cwd: "neutral", argv: ["similar", "add"] },
  { cwd: "neutral", argv: ["similar", "add", "--root", repo, "--agent"] },
];
const surprisesCases = [
  ["surprises"], ["surprises", "--agent"], ["surprises", "--experimental"], ["surprises", "--experimental", "--agent"],
  ["surprises", "--experimental", "--top", "1"], ["surprises", "--experimental", "--top", "x", "--agent"],
  ["surprises", "--experimental", "--sample", "3", "--agent"], ["surprises", "--experimental", "--neighbors", "2", "--agent"],
  ["surprises", "--experimental", "--dir-depth", "1", "--agent"], ["surprises", "--experimental", "--min-sim", "0.2", "--agent"],
  ["surprises", "--experimental", "--min-sim", "-1", "--agent"], ["surprises", "--experimental", "--min-sim", "0.87", "--agent"],
  ["surprises", "--experimental", "--max-rows", "5", "--agent"],
  ["surprises", "--experimental", "--include-tests", "--include-generated", "--include-eval"],
  ["surprises", "--experimental", "--include-tests", "--agent"],
  ["surprises", "--experimental", "--in", "src", "--agent"], ["surprises", "--experimental", "--exclude", "tests", "--agent"],
  ["surprises", "--experimental", "--in", "../x"], ["surprises", "--experimental", "--root", "scratch"],
  ["surprises", "--experimental", "--root", "nope"],
  { cwd: "neutral", argv: ["surprises", "--experimental"] },
  { cwd: "neutral", argv: ["surprises", "--experimental", "--root", repo, "--agent"] },
];
const skeletonCases = [
  ["skeleton", "src/math.ts"], ["skeleton", "src/math.ts", "--agent"], ["skeleton", "src/math.ts", "--json"],
  ["skeleton", "src/math.ts", "--no-summary"], ["skeleton", "py/stats.py"], ["skeleton", "swift/Greeter.swift", "--json"],
  ["skeleton", "README.md"], ["skeleton", "docs/guide.md", "--json"], ["skeleton", "docs/guide.md", "--agent"],
  ["skeleton", "src/nope.ts"], ["skeleton", "../x.ts"], ["skeleton", "src"], ["skeleton", "."],
  ["skeleton", "Calculator"], ["skeleton", "add", "--agent"], ["skeleton", "add", "--json"], ["skeleton", "greet"],
  ["skeleton", "nope"], ["skeleton", "nope", "--json"],
  ["skeleton", "src/math.ts,src/app.ts"], ["skeleton", "src/math.ts, nope.ts", "--json"], ["skeleton", "src/math.ts,../x.ts"],
  ["skeleton", "README.md,py/stats.py", "--agent"],
  ["skeleton", "math helpers"], ["skeleton", "math helpers", "--agent"], ["skeleton", "math helpers", "-l", "1", "--json"],
  ["skeleton", "math helpers", "-l", "x"], ["skeleton", "format a result", "-l", "20", "--agent"],
  { cwd: "neutral", argv: ["skeleton", "src/math.ts"] },
  { cwd: "neutral", argv: ["skeleton", `${repo}/src/math.ts`] },
  { cwd: "neutral", argv: ["skeleton", "add"] },
];
const symbolsCases = [
  ["symbols"], ["symbols", "--agent"], ["symbols", "add"], ["symbols", "add", "--agent"], ["symbols", "Calc", "-l", "1"],
  ["symbols", "-l", "2"], ["symbols", "-l", "2", "--agent"], ["symbols", "-l", "x", "--agent"], ["symbols", "-l", "0"],
  ["symbols", "-l", "-4", "--agent"], ["symbols", "-p", "src"], ["symbols", "-p", "src", "--agent"], ["symbols", "-p", "src/"],
  ["symbols", "-p", "py", "--agent"], ["symbols", "-p", "../x"], ["symbols", "-p", "../x", "--agent"], ["symbols", "-p", "/tmp"],
  ["symbols", "nope"], ["symbols", "nope", "--agent"], ["symbols", "--root", "nope"], ["symbols", "--root", "scratch"],
  { cwd: "neutral", argv: ["symbols"] },
  { cwd: "neutral", argv: ["symbols", "--root", repo, "--agent"] },
  { cwd: "neutral", argv: ["symbols", "add", "--root", repo, "-p", "src"] },
];
const ALL = { search: searchCases, peek: peekCases, trace: traceCases, impact: impactCases, dead: deadCases, audit: auditCases, similar: similarCases, surprises: surprisesCases, extract: extractCases, skeleton: skeletonCases, symbols: symbolsCases };
const which = (args.commands ?? Object.keys(ALL).join(",")).split(",");
const scratchCases = which.flatMap((k) => ALL[k] ?? []).map((c) => (Array.isArray(c) ? { cwd: "repo", argv: c } : c));

// Read-only cases on the live daemon. Kept to the daemon-answered paths.
const liveCases = [
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--agent"],
  ["search", "where does the api load env config", "--root", LIVE_ROOT, "--plain"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--compact", "-m", "8"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--agent", "--in", "packages/api"],
  ["search", "graphql permission check", "--root", LIVE_ROOT, "--agent", "--explain", "-m", "4"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--symbol", "--agent"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--context-for-llm", "--budget", "600"],
  ["search", "createDb opens a dev database", "--root", LIVE_ROOT, "--skeleton", "-m", "2"],
  ["peek", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["peek", "createDb", "--root", LIVE_ROOT],
  ["trace", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["trace", "createDb", "--root", LIVE_ROOT],
  ["trace", "createDb", "--root", LIVE_ROOT, "--inbound", "--agent"],
  ["trace", "createDb", "--root", LIVE_ROOT, "--inbound"],
  ["trace", "createDb", "--root", LIVE_ROOT, "--raw", "--agent", "-d", "2"],
  ["impact", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["impact", "createDb", "--root", LIVE_ROOT],
  ["impact", "createDb", "--root", LIVE_ROOT, "--rollup", "--agent"],
  ["impact", "packages/api/src/lib/config/acs.ts", "--root", LIVE_ROOT],
  ["impact", "createDb", "--root", LIVE_ROOT, "--no-tests"],
  ["dead", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["dead", "createDb", "--root", LIVE_ROOT],
  ["audit", "--root", LIVE_ROOT, "--agent", "--in", "packages/api/src/lib"],
  ["audit", "--root", LIVE_ROOT, "--in", "packages/api/src/lib", "--top", "5"],
  ["similar", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["similar", "createDb", "--root", LIVE_ROOT, "-m", "8"],
  ["surprises", "--experimental", "--root", LIVE_ROOT, "--agent", "--in", "packages", "--sample", "40", "--max-rows", "5000"],
  ["surprises", "--experimental", "--root", LIVE_ROOT, "--in", "packages", "--sample", "40", "--max-rows", "5000", "--top", "3"],
  ["extract", "createDb", "--root", LIVE_ROOT, "--agent"],
  ["extract", "createDb", "--root", LIVE_ROOT],
  ["extract", "createDb", "--root", LIVE_ROOT, "--imports", "--no-tests"],
  ["extract", "createDb", "--root", LIVE_ROOT, "--agent", "--imports", "--in", "packages/api"],
  ["symbols", "--root", LIVE_ROOT, "--agent", "-l", "30"],
  ["symbols", "createDb", "--root", LIVE_ROOT],
  ["symbols", "--root", LIVE_ROOT, "-p", "packages/api/src/lib", "-l", "10"],
  ["symbols", "Db", "--root", LIVE_ROOT, "-p", "packages/db", "--agent"],
].filter((argv) => which.includes(argv[0]));

// --- Running ----------------------------------------------------------------

function run(binary, c, runEnv) {
  const command = binary === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = binary === "node" ? [NODE_ENTRY, ...c.argv] : c.argv;
  const cwd = c.cwd === "repo" ? repo : c.cwd === "neutral" ? neutral : c.cwd;
  const r = spawnSync(command, argv, { cwd, env: runEnv, encoding: "utf8", timeout: 120_000 });
  return { stdout: r.stdout ?? "", stderr: maskStderr(r.stderr ?? ""), code: r.status, signal: r.signal };
}

/// Worker pids, timings and log timestamps, which change on every run.
function maskStderr(text) {
  return text
    .replace(/PID:\d+/g, "PID:<pid>")
    .replace(/waited \d+ms, encoded \d+ms/g, "waited <ms>, encoded <ms>")
    .replace(/^\[\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z /gm, "[<ts> ")
    .replace(/\b\d+(\.\d+)?(ms|s)\b/g, (m) => (/^\d+(\.\d+)?(ms|s)$/.test(m) ? "<time>" : m));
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
