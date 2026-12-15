#!/usr/bin/env node
// R6-4d's acceptance harness, after ../differ.mjs: each case runs through
// Node's CLI (dist/bin.js, built from this checkout) and through the Rust
// binary called as `gmax`, each on a fresh copy of the same scratch tree at
// the same absolute path, and compares stdout, stderr, the exit code and
// every file the run left in the tree (projects.json, config.json,
// declined.json, .gmax.json markers, installer outputs, stub-call logs).
//
//   node crates/gmaxd/check/cli/admin/differ.mjs --rust <gmaxd> --out <dir> [--only <substring>]
//
// The environment is an allowlist (PATH with stubs first, LANG, HOME and the
// GMAX_* set here), so no inherited XDG, Claude or Codex variable reaches a
// command. Stubs for systemctl, claude, codex, droid, opencode and gmax log
// their argv into the tree. The Rust side runs with GMAX_NODE pointing at a
// wrapper that logs every hand-off to Node; a case of a ported command that
// hands off fails unless the case expects it.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { cases as allCases } from "./cases.mjs";
import { listDownloads, realDirs, startStub, template as downloadTemplate } from "./downloads.mjs";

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
const ORT_LIB = path.join(GMAX, "node_modules/onnxruntime-node/bin/napi-v6/linux/x64/libonnxruntime.so.1");
if (!fs.existsSync(RUST) || !args.out) {
  console.error("usage: differ.mjs --rust <gmaxd> --out <dir> [--only <s>]");
  process.exit(2);
}
if (!OUT.startsWith("/tmp/")) {
  console.error("refusing: --out must be under /tmp");
  process.exit(2);
}
const NODE_ENTRY = path.join(GMAX, "dist", "bin.js");
const VERSION = JSON.parse(fs.readFileSync(path.join(GMAX, "package.json"), "utf8")).version;

fs.rmSync(OUT, { recursive: true, force: true });
const W = path.join(OUT, "w");
const bin = path.join(OUT, "bin");
const stubs = path.join(OUT, "stubs");
const nodeCalls = path.join(OUT, "node-calls.log");
for (const d of [bin, stubs]) fs.mkdirSync(d, { recursive: true });
fs.symlinkSync(RUST, path.join(bin, "gmax"));
fs.writeFileSync(
  path.join(bin, "node-logged"),
  `#!/bin/sh\nprintf '%s\\n' "$*" >> '${nodeCalls}'\nexec '${process.execPath}' "$@"\n`,
  { mode: 0o755 },
);
for (const name of ["systemctl", "claude", "codex", "droid", "opencode", "gmax", "launchctl", "journalctl"]) {
  fs.writeFileSync(
    path.join(stubs, name),
    `#!/bin/sh\nprintf '%s %s\\n' '${name}' "$*" >> '${W}/stub-calls.log'\n${name === "systemctl" ? "exit 1" : "exit 0"}\n`,
    { mode: 0o755 },
  );
}

const ctx = { W, FIXTURE, RUST, ORT_LIB, VERSION, home: path.join(W, "home"), data: path.join(W, "data") };

function baseEnv(c) {
  const env = {
    PATH: `${stubs}:${c.cleanupRuntime ? `${uvBin}:` : ""}${path.dirname(process.execPath)}:/usr/bin:/bin`,
    LANG: process.env.LANG ?? "C.UTF-8",
    HOME: ctx.home,
    GMAX_HOME: ctx.data,
    GMAX_EMBED_MODE: "cpu",
    GMAX_WORKER_THREADS: "1",
    GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
    GMAX_LLM_PORT: "9",
    GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
    GMAX_NODE_ENTRY: NODE_ENTRY,
    GMAX_PACKAGE_ROOT: GMAX,
    ...(c.env ?? {}),
  };
  if (c.unsetGmaxHome) delete env.GMAX_HOME;
  for (const [k, v] of Object.entries(env)) if (v === undefined) delete env[k];
  return env;
}

// --- The tree ---------------------------------------------------------------

function fresh(c) {
  if (fs.existsSync(W)) spawnSync("chmod", ["-R", "u+rwx", W]);
  fs.rmSync(W, { recursive: true, force: true });
  for (const d of [ctx.home, path.join(ctx.home, ".gmax"), ctx.data, path.join(W, "neutral")]) fs.mkdirSync(d, { recursive: true });
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "models"), path.join(ctx.home, ".gmax", "models"));
  fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", "grammars"), path.join(ctx.home, ".gmax", "grammars"));
  if (c.cleanupRuntime) cleanupRuntime();
  if (c.downloads) realDirs(ctx);
  c.setup?.(ctx);
}

// A case's `cleanupRuntime` gives Node's store helpers (fts.py, prune.py)
// what prepareCleanupRuntime finds on a host that has run them before: uv on
// PATH, alone in its folder, and the pinned environment under
// ~/.gmax/runtimes. The environment is built once per run at the path it is
// used from (W is the same for every case), with its files copied rather
// than linked from uv's cache, and copied in for each side; uv's cache
// folder, which its check creates under HOME, is made beforehand.
const uvBin = path.join(OUT, "uv-bin");
const RUNTIME_TEMPLATE = path.join(OUT, "lance-runtime");
const MAINTENANCE = path.join(GMAX, "lance-maintenance");
const RUNTIME_NAME = `lance-cleanup-${createHash("sha256")
  .update(fs.readFileSync(path.join(MAINTENANCE, "pyproject.toml")))
  .update(fs.readFileSync(path.join(MAINTENANCE, "uv.lock")))
  .digest("hex")
  .slice(0, 16)}`;
function cleanupRuntime() {
  const runtimes = path.join(ctx.home, ".gmax", "runtimes");
  const environment = path.join(runtimes, RUNTIME_NAME);
  fs.mkdirSync(runtimes, { mode: 0o700 });
  fs.mkdirSync(path.join(ctx.home, ".cache"));
  if (!fs.existsSync(RUNTIME_TEMPLATE)) {
    const uv = spawnSync("sh", ["-c", "command -v uv"], { encoding: "utf8" }).stdout.trim();
    if (!uv) throw new Error("uv is not on PATH; Node's cleanup runtime needs it");
    fs.mkdirSync(uvBin, { recursive: true });
    fs.symlinkSync(uv, path.join(uvBin, "uv"));
    const r = spawnSync(uv, ["sync", "--locked", "--project", MAINTENANCE, "--no-dev", "--no-python-downloads", "--no-build"], {
      env: { ...process.env, UV_PROJECT_ENVIRONMENT: environment, UV_LINK_MODE: "copy" },
      encoding: "utf8",
    });
    if (r.status !== 0) throw new Error(`uv sync for the cleanup runtime failed: ${r.stderr}`);
    spawnSync("cp", ["-a", environment, RUNTIME_TEMPLATE]);
  } else {
    spawnSync("cp", ["-a", RUNTIME_TEMPLATE, environment]);
  }
}

const SKIP_DIRS = new Set([".cache", "lancedb", "lancedb.lease", "cache", "models", "grammars", "node_modules", "runtimes"]);
function snapshot() {
  const files = {};
  const walk = (dir) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, e.name);
      if (e.isSymbolicLink()) {
        files[path.relative(W, p)] = `-> ${fs.readlinkSync(p)}`;
      } else if (e.isDirectory()) {
        if (SKIP_DIRS.has(e.name)) {
          files[`${path.relative(W, p)}/`] = "<dir>";
          continue;
        }
        files[`${normalize(path.relative(W, p))}/`] = `<dir ${(fs.statSync(p).mode & 0o777).toString(8)}>`;
        walk(p);
      } else if (e.isSocket()) {
        files[path.relative(W, p)] = "<socket>";
      } else {
        const mode = (fs.statSync(p).mode & 0o777).toString(8);
        const body = e.name === "daemon.pid" ? "<pid>" : normalize(fs.readFileSync(p, "utf8"));
        files[normalize(path.relative(W, p))] = `[${mode}] ${body}`;
      }
    }
  };
  walk(W);
  return files;
}

const NORMALIZE = [
  [/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?Z/g, "<iso>"],
  [/"(pid|ppid)":\d+/g, '"$1":<pid>'],
  [/"at":\d+(\.\d+)?/g, '"at":<now>'],
  [/"since":\d+(\.\d+)?/g, '"since":<since>'],
  [/"startTime":\d+/g, '"startTime":<now>'],
  [/"expiresAt":\d+/g, '"expiresAt":<now>'],
  [/\.spawn-probe-\d+/g, ".spawn-probe-<pid>"],
  [/\.\d+\.tmp\b/g, ".<pid>.tmp"],
  [/\(PID: \d+/g, "(PID: <pid>"],
  [/\(PID \d+/g, "(PID <pid>"],
  [/PID:\d+/g, "PID:<pid>"],
  [/"timingsMs":\{[^}]*\}/g, '"timingsMs":<ms>'],
  // compact's after.bytes varies between 2 runs of either side (manifest timestamp varints, FTS and transaction file sizes).
  [/("after":\{"version":\d+,"rows":\d+,"deletedRows":\d+,"fragments":\d+,"bytes":)\d+/g, "$1<bytes>"],
  // A store lease holder named in a refusal is a process each side starts.
  [/ pid \d+(?=[,)])/g, " pid <pid>"],
  [/"elapsedMs":\d+/g, '"elapsedMs":<ms>'],
  // blocked-add.log records the process's own command line: node and
  // dist/bin.js for Node, the gmax binary for Rust.
  [/"argv":\[[^\]]*\]/g, '"argv":<argv>'],
  [/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d /gm, "<ts> "],
  [/\b\d+\.\d+s\b/g, "<secs>"],
  [/\b\d+ms\b/g, "<ms>"],
  [/[\d.]+ GB available/g, "<free> available"],
  [/free=[\d.]+ GB/g, "free=<free>"],
  [/quarantine-torn-store-\d{8}-\d{6}/g, "quarantine-torn-store-<stamp>"],
  // A store lease's reader marker is named by its random nonce.
  [/\/readers\/[0-9a-f-]{36}\.json\.[0-9a-f-]{36}\.tmp/g, "/readers/<nonce>.json.<nonce>.tmp"],
  // LanceDB's errors name its source files under the registry of whichever
  // machine built it: Node's prebuilt binding or this crate.
  [/\/[^\s'"]*\/registry\/src\/index\.crates\.io-[0-9a-f]+\//g, "<registry>/"],
  // setup's grammar spinner draws a frame each 80 ms a download takes, and
  // its stop erases the last one.
  [/(\x1b\[1G\x1b\[J)?[\u25D2\u25D0\u25D3\u25D1]  Checking Tree-sitter grammars\.*/g, ""],
  [/\x1b\[1G\x1b\[J(?=\u25C7  Grammars ready)/g, ""],
];
function normalize(s) {
  return NORMALIZE.reduce((t, [re, to]) => t.replace(re, to), s);
}

// --- Daemon ---------------------------------------------------------------

function ping(socket, cmd = { cmd: "ping" }, timeoutMs = 2000) {
  return new Promise((resolve) => {
    const s = net.createConnection({ path: socket });
    let buf = "";
    const done = (v) => {
      s.destroy();
      resolve(v);
    };
    s.setTimeout(timeoutMs, () => done(null));
    s.on("connect", () => s.write(`${JSON.stringify(cmd)}\n`));
    s.on("data", (d) => {
      buf += d;
      const nl = buf.indexOf("\n");
      if (nl >= 0) done(JSON.parse(buf.slice(0, nl)));
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon(c) {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(
    RUST,
    [
      "serve", "--store", path.join(ctx.data, "lancedb"), "--socket", path.join(ctx.data, "daemon.sock"),
      "--models", path.join(ctx.home, ".gmax", "models"), "--ort-lib", ORT_LIB,
      "--meta", path.join(ctx.data, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", c.daemonVersion ?? VERSION,
    ],
    { cwd: OUT, env: baseEnv(c), stdio: ["ignore", log, log] },
  );
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    const r = await ping(path.join(ctx.data, "daemon.sock"));
    if (r?.ok && r.ready !== false) return child;
    await new Promise((res) => setTimeout(res, 250));
  }
  child.kill("SIGTERM");
  throw new Error(`daemon did not become ready; see ${path.join(OUT, "daemon.log")}`);
}

async function stopDaemon(child) {
  if (!child || child.exitCode !== null) return;
  const exited = new Promise((res) => child.once("exit", res));
  child.kill("SIGTERM");
  await Promise.race([exited, new Promise((res) => setTimeout(res, 20_000))]);
}

// A daemon the command itself started (spawn_daemon) is stopped by its pid
// file, only when it is a process this run's tree owns: its command line
// names the tree (gmaxd), or its environment does (Node's daemon retitles
// itself `gmax-daemon`, so its command line names nothing). The daemon goes
// on indexing after the command exits, so its log is left to go quiet first,
// and the snapshot waits for it to exit: otherwise each side's snapshot
// catches the log at a different line, and the daemon outlives the case.
// `waitMs` gives a detached daemon (a `daemonFiles` case's) that long to
// write its pid file: Node's read-only daemon writes it after the command
// returns, and would otherwise start in the next case's tree.
async function stopSpawnedDaemon(waitMs = 0) {
  const pidFile = path.join(ctx.data, "daemon.pid");
  for (let waited = 0; waited < waitMs && !fs.existsSync(pidFile); waited += 100) await new Promise((res) => setTimeout(res, 100));
  let pid;
  try {
    pid = Number.parseInt(fs.readFileSync(path.join(ctx.data, "daemon.pid"), "utf8"), 10);
    const owned = (f) => fs.readFileSync(`/proc/${pid}/${f}`, "utf8").includes(W);
    if (!(pid > 0) || !(owned("cmdline") || owned("environ"))) return;
  } catch {
    return;
  }
  const alive = () => fs.existsSync(`/proc/${pid}`);
  const log = path.join(ctx.data, "logs", "daemon.log");
  const size = () => (fs.existsSync(log) ? fs.statSync(log).size : 0);
  const sleep = (ms) => new Promise((res) => setTimeout(res, ms));
  let last = size();
  for (let quiet = 0, waited = 0; alive() && quiet < 2000 && waited < 30_000; waited += 250) {
    await sleep(250);
    const now = size();
    quiet = now === last ? quiet + 250 : 0;
    last = now;
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch {}
  for (let waited = 0; alive() && waited < 20_000; waited += 100) await sleep(100);
}

// A `foreground` case runs a daemon in the foreground until it answers
// ready, then stops it with SIGTERM. Its own output is the daemon's log,
// which differs between Node's daemon and gmaxd, so what is compared is what
// a client sees: ready, the ping's version, whether its PID is the
// command's, the exit, and whether daemon.pid and the socket are left.
async function runForeground(command, argv, c, env) {
  if (c.ready) return runWatcher(command, argv, c, env);
  const home = c.unsetGmaxHome ? path.join(ctx.home, ".gmax") : ctx.data;
  const socket = path.join(home, "daemon.sock");
  const child = spawn(command, argv, { cwd: cwdOf(c), env, stdio: ["ignore", "pipe", "pipe"] });
  let log = "";
  child.stdout.on("data", (d) => (log += d));
  child.stderr.on("data", (d) => (log += d));
  let exit = null;
  const exited = new Promise((res) => child.once("exit", (code, signal) => res((exit = { code, signal }))));
  let pong = null;
  for (const deadline = Date.now() + 60_000; Date.now() < deadline && !exit; ) {
    const r = await ping(socket);
    if (r?.ok && r.ready !== false) {
      pong = r;
      break;
    }
    await new Promise((res) => setTimeout(res, 250));
  }
  // `ask`: [command, key] pairs sent once it is ready; each answer, or its
  // `key` alone, is compared (paths under <W> masked).
  const answers = [];
  for (const [cmd, key] of pong ? (c.ask ?? []) : []) {
    const payload = JSON.parse(JSON.stringify(cmd).replaceAll("<W>", W));
    const r = await ping(socket, payload, 10_000);
    answers.push(JSON.stringify(key ? r?.[key] : r).replaceAll(W, "<W>"));
  }
  child.kill("SIGTERM");
  const kill = setTimeout(() => child.kill("SIGKILL"), 45_000);
  const { code, signal } = await exited;
  clearTimeout(kill);
  const seen = { ready: pong !== null, version: pong?.version ?? null, pidIsCommand: pong ? pong.pid === child.pid : null, code, signal };
  if (c.ask) seen.answers = answers;
  seen.pidFileLeft = fs.existsSync(path.join(home, "daemon.pid"));
  seen.socketLeft = fs.existsSync(socket);
  fs.writeFileSync(path.join(OUT, `foreground-${env.GMAX_NODE ? "rust" : "node"}.log`), log);
  return { stdout: `${JSON.stringify(seen)}\n`, stderr: "", status: 0, signal: null };
}

// A foreground case with `ready` runs a per-project watcher, which makes no
// socket: it is ready when its stdout shows that line. After a settle, Node's
// `watch status` reads the watcher's entry (Node's CLI on both sides, so it
// also reads what gmaxd wrote), `touch` (a path under <W>) is rewritten and
// its reindex line waited for, then SIGTERM. Compared: the watcher's stdout,
// the status while it ran and after it stopped, and the exit.
async function runWatcher(command, argv, c, env) {
  const sleep = (ms) => new Promise((res) => setTimeout(res, ms));
  const child = spawn(command, argv, { cwd: cwdOf(c), env, stdio: ["ignore", "pipe", "pipe"] });
  let out = "";
  let log = "";
  child.stdout.on("data", (d) => ((out += d), (log += d)));
  child.stderr.on("data", (d) => (log += d));
  let exit = null;
  const exited = new Promise((res) => child.once("exit", (code, signal) => res((exit = { code, signal }))));
  const waitFor = async (text, ms) => {
    for (const deadline = Date.now() + ms; Date.now() < deadline && !exit && !out.includes(text); ) await sleep(100);
    return out.includes(text);
  };
  const statusEnv = { ...env };
  delete statusEnv.GMAX_NODE;
  const status = () =>
    spawnSync(process.execPath, [NODE_ENTRY, "watch", "status"], { cwd: cwdOf(c), env: statusEnv, encoding: "utf8", timeout: 60_000 }).stdout;
  const ready = await waitFor(c.ready, 120_000);
  await sleep(c.settleMs ?? 3000);
  const during = ready ? status() : "";
  let reindexed = null;
  if (ready && c.touch) {
    fs.appendFileSync(c.touch.replaceAll("<W>", W), "\n// changed\n");
    reindexed = await waitFor("Reindexed", 60_000);
  }
  child.kill("SIGTERM");
  const kill = setTimeout(() => child.kill("SIGKILL"), 45_000);
  const { code, signal } = await exited;
  clearTimeout(kill);
  const after = status();
  fs.writeFileSync(path.join(OUT, `foreground-${env.GMAX_NODE ? "rust" : "node"}.log`), log);
  const mask = (t) =>
    t
      .replace(/PID: \d+/g, "PID: <pid>")
      .replace(/Running: \d+m/g, "Running: <n>m")
      .replace(/\d{4}-\d\d-\d\dT[\d:.]+Z/g, "<time>")
      .replace(/\(\d+\.\ds\)/g, "(<s>)");
  const seen = { ready, reindexed, code, signal, stdout: mask(out), during: mask(during), after: mask(after) };
  return { stdout: `${JSON.stringify(seen, null, 1)}\n`, stderr: "", status: 0, signal: null };
}

// --- The model ----------------------------------------------------------------

// A case's `llm` starts ../mcp/llm-stub.mjs in its own process (this one
// blocks in spawnSync while the command runs), its review answer set to
// `llm`, every request logged to <W>/llm.log, and points the command at it.
const LLM_PORT = path.join(OUT, "llm-port");
function startLlm(review, env) {
  fs.rmSync(LLM_PORT, { force: true });
  const stub = new URL("../mcp/llm-stub.mjs", import.meta.url).href;
  const script = `import(${JSON.stringify(stub)}).then(async (m) => {
  const s = await m.startLlmStub({ log: ${JSON.stringify(path.join(W, "llm.log"))} });
  s.review = ${JSON.stringify(review)};
  const fs = require("node:fs");
  fs.writeFileSync(${JSON.stringify(`${LLM_PORT}.t`)}, String(s.port));
  fs.renameSync(${JSON.stringify(`${LLM_PORT}.t`)}, ${JSON.stringify(LLM_PORT)});
  setTimeout(() => process.exit(0), 150000);
});`;
  const child = spawn(process.execPath, ["-e", script], { detached: true, stdio: "ignore" });
  child.unref();
  for (let i = 0; i < 100 && !fs.existsSync(LLM_PORT); i++) spawnSync("sleep", ["0.1"]);
  env.GMAX_LLM_PORT = fs.readFileSync(LLM_PORT, "utf8");
  env.GMAX_LLM_MODEL = `/nonexistent/stub-model.gguf`;
  return child.pid;
}

// --- Running ----------------------------------------------------------------

function cwdOf(c) {
  if (c.cwdAbs) return path.join(FIXTURE, "repo");
  return c.cwd ? path.join(W, c.cwd) : path.join(W, "neutral");
}

async function runSide(which, c) {
  fresh(c);
  const daemon = c.daemon ? await startDaemon(c) : null;
  fs.rmSync(nodeCalls, { force: true });
  const command = which === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = (which === "node" ? [NODE_ENTRY] : []).concat(c.argv.map((a) => a.replaceAll("<W>", W)));
  const env = baseEnv(c);
  // A case may name its own GMAX_NODE (/bin/false: a hand-off fails).
  if (which === "rust" && !c.env?.GMAX_NODE) env.GMAX_NODE = path.join(bin, "node-logged");
  const llm = c.llm ? startLlm(c.llm, env) : null;
  const stub = c.downloads ? startStub(OUT, downloadTemplate(OUT, GMAX, FIXTURE), c, env, path.join(OUT, `dl-${which}.log`)) : null;
  const r = c.foreground
    ? await runForeground(command, argv, c, env)
    : spawnSync(command, argv, { cwd: cwdOf(c), env, encoding: "utf8", timeout: 120_000, input: c.stdin ?? "" });
  if (llm) process.kill(llm, "SIGTERM");
  if (stub) process.kill(stub, "SIGTERM");
  await stopDaemon(daemon);
  await stopSpawnedDaemon(c.daemonFiles ? 15_000 : 0);
  const handoffs = fs.existsSync(nodeCalls) ? fs.readFileSync(nodeCalls, "utf8").split("\n").filter(Boolean) : [];
  const files = c.noFiles || c.foreground ? {} : daemonless(c, snapshot());
  // Node's model download loads ONNX Runtime, which keeps a device id
  // under ~/.cache; gmaxd's download does not.
  if (c.downloads) for (const k of Object.keys(files)) if (k.startsWith("home/.cache/")) delete files[k];
  if (c.downloads && !c.noFiles) Object.assign(files, listDownloads(ctx));
  // FORCE_COLOR: clack's colors are not drawn by gmaxd (ruled: no color matching).
  const plain = (t) => (c.stripSgr ? t.replace(/\x1b\[[0-9;]*m/g, "") : t);
  return {
    stdout: normalize(plain(r.stdout ?? "").replaceAll(W, "<W>")),
    stderr: normalize(plain(r.stderr ?? "").replaceAll(W, "<W>")),
    code: r.status,
    signal: r.signal,
    files,
    handoffs,
  };
}

// A `daemonFiles` case ends in a daemon the command spawned detached, which
// may be Node's on one side and gmaxd on the other, and whose startup the
// snapshot catches at a different point on each side (stopSpawnedDaemon finds
// no daemon.pid yet). The home's mode and what only a daemon writes are left
// out of its comparison; stdout, stderr and the exit are still compared.
const DAEMON_FILES = /^data\/$|^data\/(cache|lancedb|lancedb\.lease|logs|daemon\.lock\.lock)\/|^data\/(daemon\.(lock|draining|pid)|logs\/daemon\.log)$/;
function daemonless(c, files) {
  if (!c.daemonFiles) return files;
  return Object.fromEntries(Object.entries(files).filter(([k]) => !DAEMON_FILES.test(k)));
}

function diffFiles(a, b) {
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  return keys.filter((k) => a[k] !== b[k]).map((k) => ({ file: k, node: a[k] ?? "<absent>", rust: b[k] ?? "<absent>" }));
}

const results = [];
for (const c of allCases(ctx)) {
  const label = `${c.name}: gmax ${c.argv.join(" ")}`;
  if (args.only && !label.includes(args.only)) continue;
  let node, rust;
  try {
    node = await runSide("node", c);
    rust = await runSide("rust", c);
  } catch (e) {
    results.push({ label, same: false, outSame: false, filesSame: false, error: String(e) });
    console.log(`DIFF  ${label}  harness(${e.message})`);
    continue;
  }
  const expected = c.handoffs ?? [];
  const unexpected = rust.handoffs.filter((h) => !expected.some((e) => h.includes(e)));
  const fileDiffs = diffFiles(node.files, rust.files);
  const stderrSame = c.uncaught
    ? rust.stderr.split("\n").filter(Boolean).every((line) => node.stderr.split("\n").includes(line))
    : node.stderr === rust.stderr;
  const outSame = node.stdout === rust.stdout && stderrSame && node.code === rust.code;
  // A case's `expect` is text both sides' stdout must hold, for a bug both share.
  const missed = c.expect ? Object.entries({ node, rust }).filter(([, r]) => !r.stdout.includes(c.expect)).map(([s]) => s) : [];
  const same = outSame && fileDiffs.length === 0 && unexpected.length === 0 && missed.length === 0;
  results.push({ label, same, outSame, filesSame: fileDiffs.length === 0, unexpected, missed, fileDiffs, node: { ...node, files: undefined }, rust: { ...rust, files: undefined } });
  const why = [!outSame && `out(exit node=${node.code} rust=${rust.code})`, fileDiffs.length && `files(${fileDiffs.map((d) => d.file).join(",")})`, unexpected.length && `node-handoff(${unexpected.join(" | ")})`, missed.length && `expect(${missed.join(",")} lacks ${c.expect})`].filter(Boolean).join(" ");
  console.log(`${same ? "same" : "DIFF"}  ${label}${same ? "" : `  ${why}`}`);
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
const diff = results.filter((r) => !r.same).length;
const fileCases = results.filter((r) => r.filesSame).length;
console.log(`\n${results.length - diff} of ${results.length} cases byte-equal (output ${results.filter((r) => r.outSame).length}, files ${fileCases}); results in ${path.join(OUT, "results.json")}`);
process.exit(diff ? 1 : 0);
