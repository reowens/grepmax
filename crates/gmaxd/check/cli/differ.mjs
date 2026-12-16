#!/usr/bin/env node
// Compare a prebuilt, pinned TypeScript CLI with an explicit native installation.
// node crates/gmaxd/check/cli/differ.mjs --reference <checkout> --rust <gmaxd> \
//   --payload <platform-root> --out <new-dir> [--only <label substring>]
//
// Both clients exercise the same Rust daemon implementation. The recorded
// projects retain their absolute paths. Each client gets a fresh copy of
// the store at the same path, including for store routing and legacy cases.
import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { isDeepStrictEqual, parseArgs } from "node:util";
import { hashFile } from "../../../../scripts/gmax-assets.cjs";
import { caseIds, copyStore, fixture as FIXTURE, inputs, installationExpectation, nodeIsolationFlag, outputDirectory, pin, requireReferenceLoaded } from "./inputs.mjs";

const { values: args } = parseArgs({
  options: Object.fromEntries(["reference", "rust", "payload", "out", "only", "case-ids"].map(k => [k, { type: "string" }])),
});
if (!args.out || !args.reference || !args.rust || !args.payload || args.only === "") {
  console.error("usage: differ.mjs --reference <checkout> --rust <gmaxd> --payload <platform-root> --out <new-dir> [--only <s>]");
  process.exit(2);
}
const OUT = outputDirectory(args);
const work = path.join(OUT, "work");
const home = path.join(work, "home");
const data = path.join(work, "data");
const neutral = path.join(work, "neutral");
const repo = path.join(FIXTURE, "repo");

function resetScratch() {
  fs.rmSync(work, { recursive: true, force: true });
  for (const dir of [path.join(home, ".gmax"), neutral]) fs.mkdirSync(dir, { recursive: true });
  copyStore(data);
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(home, ".gmax", "models"));
}

const env = {
  PATH: "/usr/bin:/bin",
  LANG: "C.UTF-8",
  TZ: "UTC",
  HOME: home,
  GMAX_HOME: data,
  GMAX_EMBED_MODE: "cpu",
  GMAX_WORKER_THREADS: "1",
  GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
  GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
  GMAX_LLM_PORT: "9",
  GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
};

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

function guidanceKind(state, role, variant, argv) {
  const command = argv.join(" ");
  if ((state === "down" && variant === "help" && ["--help", "help", "-h", "mcp --help"].includes(command)) ||
      (state === "legacy" && role === "neutral" && variant === "edge" && command === "--help")) return "help";
  if (role !== "neutral") return null;
  if ((["down", "up"].includes(state) && variant === "commands" && ["status", "status --agent", "status --current"].includes(command)) ||
      (state === "stores" && variant === "edge" && ["status", "status --agent"].includes(command))) return "status";
  return null;
}

function guidanceStdout(c, stdout, installation) {
  if (c.guidance === "help") {
    const start = c.argv[0] === "mcp" ? "Usage: mcp [options]\n" : "Usage: gmax [options] [command]\n";
    const end = c.argv[0] === "mcp" ? "  -h, --help  display help for command\n" : "  help [command]                     display help for command\n";
    if (!(c.state === "legacy" ? stdout.includes(`\n${start}`) : stdout.startsWith(start)) || !stdout.endsWith(end)) return null;
    return `${stdout}\n${installation.help}\n`;
  }
  const root = `'${c.cwd.replaceAll("'", "'\\''")}'`;
  const context = `Gmax current repo: ${JSON.stringify(c.cwd)}; index=not_registered; matchedRoot=null; daemon=unobserved.\n` +
    'gmax has not indexed this repo. gmax searches code by meaning, which answers "where is X" or "how does Y happen" questions when you do not know the names to grep for. ' +
    "Ask the person once whether to index this repo with gmax (it runs locally; the first index of a large repo can take a while). ";
  const first = `${context}If they say yes, run gmax add ${root} (if the gmax command is missing, `;
  const last = `). If they say no, run gmax decline ${root} so later sessions do not ask again. Do not index without a yes; until then use Grep and rg.\n`;
  const old = `${first}install it first with npm install -g grepmax${last}`;
  if (!stdout.includes(old) || stdout.indexOf(old) !== stdout.lastIndexOf(old)) return null;
  return stdout.replace(old, () => `${first}${installation.pathHint}${last}`);
}

// LMDB's lock pages hold process-specific reader slots. Their existence and
// modes are observable, but byte parity is only meaningful for the store data.
const lmdbLocks = new Set([
  "data/cache/meta.lmdb-lock", "data/cache/watchers.lmdb-lock", "home/.gmax/cache/watchers.lmdb-lock",
]);
function snapshotFiles() {
  const files = new Map();
  function visit(dir) {
    for (const name of fs.readdirSync(dir).sort()) {
      const file = path.join(dir, name);
      const key = path.relative(work, file);
      const stat = fs.lstatSync(file);
      const mode = (stat.mode & 0o7777).toString(8);
      if (stat.isDirectory()) {
        files.set(key, { kind: "directory", mode });
        visit(file);
      } else if (stat.isSymbolicLink()) {
        files.set(key, { kind: "symlink", mode, target: fs.readlinkSync(file) });
      } else if (stat.isFile()) {
        files.set(key, { kind: "file", mode, sha256: lmdbLocks.has(key) ? undefined : hashFile(file) });
      } else {
        files.set(key, { kind: (stat.mode & 0o170000).toString(8), mode });
      }
    }
  }
  visit(work);
  return files;
}

function changedFiles(before, after) {
  const keys = [...new Set([...before.keys(), ...after.keys()])].sort();
  return keys.filter(key => !isDeepStrictEqual(before.get(key), after.get(key)))
    .map(file => ({ file, before: before.get(file) ?? null, after: after.get(file) ?? null }));
}

// Keep the original labels for --only. The variant disambiguates repeated
// down-state list commands in the uncaught and normal command sets.
const requested = caseIds(args, "core");
const cases = [];
function addCase(state, variant, cwd, argv, edge) {
  const role = cwd === repo ? "repo" : "neutral";
  const label = `[${edge ? state : "daemon " + state}] (${role}) gmax ${argv.join(" ")}`;
  const id = JSON.stringify(["core", state, role, variant, argv]);
  const selected = requested ? requested.has(id) : !args.only || label.includes(args.only);
  cases.push({ id, label, state, cwd, argv, edge, selected, uncaught: uncaughtIn(edge?.name, argv),
    guidance: guidanceKind(state, role, variant, argv) });
}
for (const state of ["down", "up"]) {
  for (const cwd of [repo, neutral]) {
    const sets = state === "down" ? { help, errors, uncaught: UNCAUGHT, commands } : { commands };
    for (const [variant, rows] of Object.entries(sets)) {
      for (const argv of rows) addCase(state, variant, cwd, argv);
    }
  }
}
for (const edge of EDGES) {
  for (const [cwd, argv] of edge.runs) addCase(edge.name, "edge", cwd, argv, edge);
}

function run(client, c) {
  const runEnv = { ...client.env };
  if (c.edge?.unsetHome) delete runEnv.GMAX_HOME;
  const before = c.guidance ? snapshotFiles() : null;
  const r = spawnSync(client.command, [...client.prefix, ...c.argv], {
    argv0: client.argv0, cwd: c.cwd, env: runEnv, encoding: "utf8", timeout: 60_000, killSignal: "SIGKILL",
  });
  if (r.error) throw new Error(`${c.label}: ${r.error.message}`, { cause: r.error });
  if (client.command === process.execPath) requireReferenceLoaded(r.stderr, c.label);
  const observation = { stdout: r.stdout ?? "", stderr: r.stderr ?? "", code: r.status, signal: r.signal };
  if (before) return { ...observation, fileChanges: changedFiles(before, snapshotFiles()) };
  return { ...observation, stdout: normalize(observation.stdout), stderr: normalize(observation.stderr) };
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
      if (nl >= 0) {
        try { done(JSON.parse(buf.slice(0, nl))); } catch { done(null); }
      }
    });
    s.on("error", () => done(null));
    s.on("end", () => done(null));
  });
}

async function withDaemon(candidate, rustEnv, side, runCases) {
  const file = path.join(OUT, `daemon-${side}.log`);
  const log = fs.openSync(file, "a");
  let child;
  try {
    child = spawn(candidate.binary, [
      "serve", "--store", path.join(data, "lancedb"), "--socket", path.join(data, "daemon.sock"),
      "--models", path.join(home, ".gmax", "models"), "--ort-lib", candidate.ort,
      "--meta", path.join(data, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", candidate.version,
    ], { argv0: "gmaxd", cwd: work, env: rustEnv, stdio: ["ignore", log, log] });
  } finally {
    fs.closeSync(log);
  }
  let failure;
  child.on("error", err => { failure = err; });
  const closed = new Promise(resolve => child.once("close", resolve));
  const running = () => child.pid && child.exitCode === null && child.signalCode === null;
  try {
    const deadline = Date.now() + 60_000;
    while (running() && Date.now() < deadline) {
      const r = await ping(path.join(data, "daemon.sock"));
      if (r?.ok && r.ready !== false) {
        // Only the PID of the owned scratch daemon is variable. A stale
        // or unrelated PID must still show up as a difference.
        runCases(child.pid);
        if ((await ping(path.join(data, "daemon.sock")))?.ok && running()) return;
        break;
      }
      await new Promise(res => setTimeout(res, 250));
    }
    throw failure ?? new Error(`Daemon unavailable during ${side} cases, see ${file}`);
  } finally {
    if (running()) child.kill("SIGTERM");
    const timeout = setTimeout(() => { if (running()) child.kill("SIGKILL"); }, 20_000);
    await closed;
    clearTimeout(timeout);
  }
}

const selected = cases.filter(c => c.selected);
const results = [];
function compare(c, node, rust) {
  if (c.argv.length === 1 && ["-V", "--version"].includes(c.argv[0])) {
    const versionMatches = (observation, version) => observation.stdout === `${version}\n` &&
      !observation.stderr && observation.code === 0 && !observation.signal;
    const same = versionMatches(node, report.inputs.reference.version) && versionMatches(rust, report.inputs.candidate.version);
    results.push({ id: c.id, label: c.label, same, intended: "Each client reports its own version", node, rust });
    console.log(`${same ? "intended" : "DIFF"}  ${c.label}`);
    return;
  }
  if (c.guidance) {
    const misses = [];
    const expected = guidanceStdout(c, node.stdout, installationExpectation(report.inputs.candidate.root));
    if (expected === null || rust.stdout !== expected) misses.push("stdout");
    for (const [side, observation] of Object.entries({ node, rust })) {
      if (observation.stderr !== "") misses.push(`${side} stderr`);
      if (observation.code !== 0 || observation.signal !== null) misses.push(`${side} exit`);
      if ((c.guidance === "help" || c.argv[1] === "--current") && observation.fileChanges.length)
        misses.push(`${side} files changed`);
    }
    if (!isDeepStrictEqual(node.fileChanges, rust.fileChanges)) misses.push("files or modes");
    const same = misses.length === 0;
    results.push({ id: c.id, label: c.label, same, ...(same && { intended: "Installation guidance" }), misses, node, rust });
    console.log(`${same ? "intended" : "DIFF"}  ${c.label}${same ? "" : `  (${misses.join(", ")})`}`);
    return;
  }
  const stderrSame = c.uncaught
    ? rust.stderr.split("\n").filter(Boolean).every(line => node.stderr.split("\n").includes(line))
    : node.stderr === rust.stderr;
  const same = node.stdout === rust.stdout && stderrSame && node.code === rust.code && !node.signal && !rust.signal;
  results.push({ id: c.id, label: c.label, same, node, rust });
  console.log(`${same ? "same" : "DIFF"}  ${c.label}${same ? "" : `  (exit node=${node.code} rust=${rust.code})`}`);
}

async function runSide(side, client, candidate, rustEnv) {
  resetScratch();
  function runCases(rows, daemonPid) {
    for (const c of rows) {
      c.edge?.beforeEach?.();
      const observation = run(client, c);
      if (daemonPid && c.argv[0] === "status" && c.argv.includes("--json")) {
        observation.stdout = observation.stdout.replace(`"running":true,"pid":${daemonPid},`, '"running":true,"pid":<daemon>,');
      }
      if (side === "node") c.node = observation;
      else compare(c, c.node, observation);
    }
  }
  runCases(selected.filter(c => c.state === "down"));
  const up = selected.filter(c => c.state === "up");
  if (up.length) await withDaemon(candidate, rustEnv, side, pid => runCases(up, pid));
  for (const edge of EDGES) {
    const rows = selected.filter(c => c.edge === edge);
    if (!rows.length) continue;
    edge.setup();
    try { runCases(rows); } finally { edge.teardown(); }
  }
}

const report = {
  group: "core", pin, caseIds: args["case-ids"], only: args.only ?? null, complete: false,
  driver: { differSha256: hashFile(new URL(import.meta.url)), inputsSha256: hashFile(new URL("./inputs.mjs", import.meta.url)) },
  normalization: NORMALIZE.map(([re, to]) => [String(re), to]),
  uncaught: "Each nonempty Rust stderr line must occur in Node stderr",
  inventory: cases.map(({ id, label, selected, uncaught }) => ({ id, label, selected, uncaught })),
};
function write(name, value) {
  fs.writeFileSync(path.join(OUT, name), JSON.stringify(value, null, 1) + "\n");
}
try {
  if (requested && selected.length !== requested.size) throw new Error("Unknown core case IDs");
  if (!selected.length) throw new Error("No core cases matched --only");
  const ids = new Set();
  for (const { id } of cases) {
    if (ids.has(id)) throw new Error(`Duplicate core case ID: ${id}`);
    ids.add(id);
  }
  report.inputs = inputs(args, env, OUT);
  const { reference, candidate } = report.inputs;
  const rustEnv = { ...env, GMAX_PACKAGE_ROOT: candidate.root };
  const nodeEnv = { ...env, GMAX_PACKAGE_ROOT: reference.root, GMAX_NODE_ENTRY: reference.entry };
  await runSide("node", {
    command: process.execPath, prefix: [nodeIsolationFlag, reference.entry], env: nodeEnv,
  }, candidate, rustEnv);
  await runSide("rust", {
    command: candidate.binary, argv0: "gmax", prefix: [], env: rustEnv,
  }, candidate, rustEnv);
  report.complete = !requested && selected.length === cases.length;
  const paired = results.filter(r => !r.intended);
  const equal = paired.filter(r => r.same).length;
  console.log(`\n${equal} of ${paired.length} comparisons matched, ${results.length - paired.length} intended checks, ${cases.length - selected.length} filtered. Results in ${OUT}`);
  if (results.some(r => !r.same)) process.exitCode = 1;
} catch (err) {
  report.error = err.message;
  console.error(err);
  process.exitCode = 2;
} finally {
  const compared = new Map(results.map(r => [r.id, r]));
  for (const row of report.inventory) {
    const result = compared.get(row.id);
    row.status = !row.selected ? "filtered" : !result ? "uncovered" : !result.same ? "failed" : result.intended ? "intended" : "equal";
  }
  report.uncovered = report.inventory.filter(c => c.status === "uncovered").map(c => c.id);
  report.failed = results.filter(r => !r.same).map(r => r.id);
  write("results.json", results);
  write("inventory.json", report);
}
