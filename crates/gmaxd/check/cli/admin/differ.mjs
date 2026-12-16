#!/usr/bin/env node
// R6-4d's acceptance harness, after ../differ.mjs: each case runs through
// Node's CLI (dist/bin.js, built from the pinned checkout) and through the Rust
// binary called as `gmax`, each on a fresh copy of the same scratch tree at
// the same absolute path, and compares stdout, stderr, the exit code and
// every file the run left in the tree (projects.json, config.json,
// declined.json, .gmax.json markers, installer outputs, stub-call logs).
//
//   node crates/gmaxd/check/cli/admin/differ.mjs --reference <checkout> --payload <platform-root> --rust <gmaxd> --out <dir> [--only <substring>]
//
// The environment is an allowlist (PATH with stubs first, LANG, HOME and the
// GMAX_* set here), so no inherited XDG, Claude or Codex variable reaches a
// command. Stubs for systemctl, claude, codex, droid, opencode and gmax log
// their argv into the tree. The Rust side runs with GMAX_NODE pointing at a
// wrapper that logs every hand-off to Node; a case of a ported command that
// hands off fails unless the case expects it.
import { spawn, spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { adapterExpectation } from "./adapters.mjs";
import { cases as allCases } from "./cases.mjs";
import { doctorExpectation } from "./doctor.mjs";
import { listDownloads, realDirs, startStub, template as downloadTemplate } from "./downloads.mjs";
import { droidExpectation } from "./droid.mjs";
import { guidanceExpectation } from "./guidance.mjs";
import { lifecycleExpectation, registryFailureMatches } from "./lifecycle.mjs";

import { isDeepStrictEqual } from "node:util";
import { comparison, nodeIsolationFlag, requireReferenceLoaded, stopDaemon } from "../inputs.mjs";
const { args, OUT, FIXTURE, RUST, ORT_LIB, VERSION, NODE_ENTRY, reference, candidate, sideEnv, plan, finish } =
  comparison("admin", import.meta.url);
const GMAX = reference.root;
const { open } = createRequire(NODE_ENTRY)("lmdb");
if (!OUT.startsWith("/tmp/")) {
  console.error("refusing: --out must be under /tmp");
  process.exit(2);
}

const W = path.join(OUT, "w");
const bin = path.join(OUT, "bin");
const stubs = path.join(OUT, "stubs");
const nodeCalls = path.join(OUT, "node-calls.log");
for (const d of [bin, stubs]) fs.mkdirSync(d, { recursive: true });
fs.symlinkSync(RUST, path.join(bin, "gmax"));
fs.writeFileSync(
  path.join(bin, "node-logged"),
  `#!/bin/sh\nprintf '%s\\n' "$*" >> '${nodeCalls.replaceAll("'", "'\\''")}'\nexec '${process.execPath.replaceAll("'", "'\\''")}' "$@"\n`,
  { mode: 0o755 },
);
for (const name of ["systemctl", "claude", "codex", "droid", "opencode", "gmax", "launchctl", "journalctl"]) {
  fs.writeFileSync(
    path.join(stubs, name),
    `#!/bin/sh\nprintf '%s %s\\n' '${name}' "$*" >> '${W}/stub-calls.log'\n${name === "systemctl" ? "exit 1" : "exit 0"}\n`,
    { mode: 0o755 },
  );
}

const ctx = { reference, candidate, W, FIXTURE, RUST, ORT_LIB, VERSION, home: path.join(W, "home"), data: path.join(W, "data") };

function baseEnv(c, side = "rust") {
  const env = {
    PATH: `${stubs}:${c.cleanupRuntime ? `${uvBin}:` : ""}${path.dirname(process.execPath)}:/usr/bin:/bin`,
    ...(c.cleanupRuntime && { UV_OFFLINE: "1" }),
    LANG: process.env.LANG ?? "C.UTF-8",
    HOME: ctx.home,
    GMAX_HOME: ctx.data,
    GMAX_EMBED_MODE: "cpu",
    GMAX_WORKER_THREADS: "1",
    GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
    GMAX_LLM_PORT: "9",
    GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
    ...sideEnv(side),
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
// ~/.gmax/runtimes. Copy a prepared environment for each side.
const uvBin = path.join(OUT, "uv-bin");
const MAINTENANCE = path.join(GMAX, "lance-maintenance");
function cleanupRuntime() {
  const prepared = args["cleanup-runtime"];
  if (!prepared || !args.uv || !path.isAbsolute(prepared) || !path.isAbsolute(args.uv))
    throw new Error("Cleanup cases require absolute --cleanup-runtime and --uv paths");
  const source = fs.realpathSync(prepared);
  const uv = fs.realpathSync(args.uv);
  for (const file of [uv, path.join(source, "bin", "python")]) {
    if (!fs.statSync(file).isFile()) throw new Error(`Expected executable: ${file}`);
    fs.accessSync(file, fs.constants.X_OK);
  }
  const name = `lance-cleanup-${createHash("sha256")
    .update(fs.readFileSync(path.join(MAINTENANCE, "pyproject.toml")))
    .update(fs.readFileSync(path.join(MAINTENANCE, "uv.lock")))
    .digest("hex").slice(0, 16)}`;
  const runtimes = path.join(ctx.home, ".gmax", "runtimes");
  fs.mkdirSync(runtimes, { mode: 0o700 });
  fs.mkdirSync(path.join(ctx.home, ".cache"));
  fs.mkdirSync(uvBin, { recursive: true });
  const shim = path.join(uvBin, "uv");
  if (!fs.existsSync(shim)) fs.symlinkSync(uv, shim);
  fs.cpSync(source, path.join(runtimes, name), { recursive: true, verbatimSymlinks: true });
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
        const mode = (fs.statSync(p).mode & 0o7777).toString(8);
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
      if (nl >= 0) { try { done(JSON.parse(buf.slice(0, nl))); } catch { done(null); } }
    });
    s.on("error", () => done(null));
  });
}

async function startDaemon(c, which) {
  // A matching daemon must match the client being exercised. Keep the
  // explicit old version in the upgrade and start-only cases.
  const version = which === "node" ? reference.version : candidate.version;
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(
    RUST,
    [
      "serve", "--store", path.join(ctx.data, "lancedb"), "--socket", path.join(ctx.data, "daemon.sock"),
      "--models", path.join(ctx.home, ".gmax", "models"), "--ort-lib", ORT_LIB,
      "--meta", path.join(ctx.data, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", c.daemonVersion ?? version,
    ],
    { argv0: "gmaxd", cwd: OUT, env: baseEnv(c), stdio: ["ignore", log, log] },
  );
  fs.closeSync(log);
  let failure;
  child.once("error", error => { failure = error; });
  const deadline = Date.now() + 60_000;
  while (!failure && child.exitCode === null && child.signalCode === null && Date.now() < deadline) {
    const r = await ping(path.join(ctx.data, "daemon.sock"));
    if (r?.ok && r.ready !== false) return child;
    await new Promise((res) => setTimeout(res, 250));
  }
  await stopDaemon(child);
  throw failure ?? new Error(`daemon did not become ready; see ${path.join(OUT, "daemon.log")}`);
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
  let spawnError;
  child.once("error", error => { spawnError = error; });
  const exited = new Promise((res) => child.once("close", (code, signal) => res((exit = { code, signal }))));
  let pong, answers;
  try {
    pong = null;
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
    answers = [];
    for (const [cmd, key] of pong ? (c.ask ?? []) : []) {
      const payload = JSON.parse(JSON.stringify(cmd).replaceAll("<W>", W));
      const r = await ping(socket, payload, 10_000);
      if (r === null) throw new Error(`Foreground daemon did not answer ${payload.cmd}`);
      answers.push(JSON.stringify(key ? r[key] : r)?.replaceAll(W, "<W>") ?? "<missing>");
    }
  } finally {
    await stopDaemon(child, 45_000);
  }
  const { code, signal } = await exited;
  if (spawnError) throw spawnError;
  if (env.GMAX_NODE_ENTRY) requireReferenceLoaded(log, c.name);
  const seen = { ready: pong !== null, version: pong?.version ?? null, pidIsCommand: pong ? pong.pid === child.pid : null, code, signal };
  if (c.ask) seen.answers = answers;
  seen.pidFileLeft = fs.existsSync(path.join(home, "daemon.pid"));
  seen.socketLeft = fs.existsSync(socket);
  fs.writeFileSync(path.join(OUT, `foreground-${env.GMAX_NODE ? "rust" : "node"}.log`), log);
  return { stdout: `${JSON.stringify(seen)}\n`, stderr: "", status: 0, signal: null };
}

// A foreground case with `ready` runs a per-project watcher, which makes no
// socket: it is ready when its stdout shows that line. After a settle, the
// independent reader records the watcher entry, `touch` (a path under <W>) is rewritten and
// its reindex line waited for, then SIGTERM. Compared: the watcher's stdout,
// the status while it ran and after it stopped, and the exit.
async function runWatcher(command, argv, c, env) {
  const child = spawn(command, argv, { cwd: cwdOf(c), env, stdio: ["ignore", "pipe", "pipe"] });
  let out = "";
  let log = "";
  child.stdout.on("data", (d) => ((out += d), (log += d)));
  child.stderr.on("data", (d) => (log += d));
  let exit = null;
  let spawnError;
  child.once("error", error => { spawnError = error; });
  const exited = new Promise((res) => child.once("close", (code, signal) => res((exit = { code, signal }))));
  const waitFor = async (text, ms, output = () => out) => {
    for (const deadline = Date.now() + ms; Date.now() < deadline && !exit && !output().includes(text); ) await sleep(100);
    return output().includes(text);
  };
  // Observe both implementations with the same read-only LMDB reader.
  const status = async () => {
    const file = path.join(ctx.data, "cache", "watchers.lmdb");
    if (!fs.existsSync(file)) return [];
    const db = open({ path: file, compression: true, readOnly: true });
    try {
      return Array.from(db.getRange(), ({ value }) => ({
        root: value.projectRoot, pidIsChild: value.pid === child.pid, status: value.status,
        indexing: value.indexState?.indexing, pendingFiles: value.indexState?.pendingFiles,
        mode: value.indexState?.watcherMode, lastError: value.lastError,
      }));
    } finally { await db.close(); }
  };
  let ready, during, reindexed, deferred;
  try {
    ready = await waitFor(c.ready, 120_000);
    await sleep(c.settleMs ?? 3000);
    during = ready ? await status() : [];
    reindexed = null;
    if (ready && c.touch) {
      // A comment-only edit can leave all indexed chunks unchanged.
      fs.appendFileSync(c.touch.replaceAll("<W>", W), "\nexport function changed() { return 42; }\n");
      if (c.defer) {
        deferred = await waitFor("Embedding backend unavailable — preserving file retry budgets", 60_000, () => log);
        reindexed = out.includes("Reindexed");
      } else {
        reindexed = await waitFor("Reindexed", 60_000);
      }
    }
  } finally {
    await stopDaemon(child, 45_000);
  }
  const { code, signal } = await exited;
  if (spawnError) throw spawnError;
  if (env.GMAX_NODE_ENTRY) requireReferenceLoaded(log, c.name);
  const after = await status();
  fs.writeFileSync(path.join(OUT, `foreground-${env.GMAX_NODE ? "rust" : "node"}.log`), log);
  const mask = (t) =>
    t
      .replace(/PID: \d+/g, "PID: <pid>")
      .replace(/Running: \d+m/g, "Running: <n>m")
      .replace(/\d{4}-\d\d-\d\dT[\d:.]+Z/g, "<time>")
      .replace(/\(\d+\.\ds\)/g, "(<s>)");
  const seen = { ready, reindexed, deferred, code, signal, stdout: mask(out), during, after };
  if (!ready || !during.some(v => v.pidIsChild) || after.some(v => v.pidIsChild) ||
      (c.defer ? !deferred || reindexed : reindexed === false))
    throw new Error("Foreground watcher lifecycle mismatch: " + JSON.stringify(seen));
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

// A detached project watcher has no daemon.pid. Wait for the advertised
// child to exit before fresh() can replace its home and registry.
async function waitForProjectWatcher(stdout) {
  const pid = /^Watcher started for repo \(PID: ([1-9]\d*), log: /.exec(stdout)?.[1];
  if (!pid) throw new Error("Missing background project watcher PID");
  const deadline = Date.now() + 15_000;
  for (;;) {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      if (stat[stat.lastIndexOf(")") + 2] === "Z") break;
    } catch (error) {
      if (error.code === "ENOENT" || error.code === "ESRCH") break;
      throw error;
    }
    if (Date.now() >= deadline) throw new Error("Background project watcher did not exit");
    await sleep(25);
  }
  const log = fs.readFileSync(path.join(ctx.data, "logs", "watch-repo.log"), "utf8");
  if (!log.includes("Project not registered. Run: gmax add ")) throw new Error("Missing unregistered project refusal");
}

async function runSide(which, c) {
  fresh(c);
  const env = baseEnv(c, which);
  const registryPath = path.join(env.GMAX_HOME ?? path.join(ctx.home, ".gmax"), "projects.json");
  const registry = () => fs.existsSync(registryPath) ? fs.readFileSync(registryPath, "utf8") : null;
  const statRegistry = () => fs.lstatSync(registryPath, { bigint: true, throwIfNoEntry: false });
  const before = statRegistry();
  const previous = c.refusal ? registry() : null;
  const daemon = c.daemon ? await startDaemon(c, which) : null;
  fs.rmSync(nodeCalls, { force: true });
  const command = which === "node" ? process.execPath : path.join(bin, "gmax");
  const argv = (which === "node" ? [nodeIsolationFlag, NODE_ENTRY] : []).concat(c.argv.map((a) => a.replaceAll("<W>", W)));
  // The pin's direct bin.js needs no native payload. A configured exec
  // must discover its own adjacent manifest, never the reference tree.
  if (which === "node") delete env.GMAX_PACKAGE_ROOT;
  // A case may name its own GMAX_NODE (/bin/false: a hand-off fails).
  if (which === "rust" && !c.env?.GMAX_NODE) env.GMAX_NODE = path.join(bin, "node-logged");
  let llm, stub, r;
  try {
    if (c.llm) llm = startLlm(c.llm, env);
    if (c.downloads) stub = startStub(OUT, downloadTemplate(OUT, GMAX, FIXTURE), c, env, path.join(OUT, `dl-${which}.log`));
    if (which === "rust") delete env.NODE_OPTIONS;
    r = c.foreground
      ? await runForeground(command, argv, c, env)
      : spawnSync(command, argv, { cwd: cwdOf(c), env, encoding: "utf8", timeout: 120_000, input: c.stdin ?? "" });
  } finally {
    for (const pid of [llm, stub]) if (pid) {
      try { process.kill(pid, "SIGTERM"); } catch (e) { if (e.code !== "ESRCH") throw e; }
    }
    await stopDaemon(daemon);
    await stopSpawnedDaemon(c.daemonFiles ? 15_000 : 0);
  }
  if (r.error) throw r.error;
  if (c.waitForProjectWatcher && r.status === 0) await waitForProjectWatcher(r.stdout);
  if (which === "node") requireReferenceLoaded(r.stderr, c.name);
  const handoffs = fs.existsSync(nodeCalls) ? fs.readFileSync(nodeCalls, "utf8").split("\n").filter(Boolean) : [];
  const files = c.noFiles || c.foreground ? {} : daemonless(c, snapshot());
  // Check even when both clients use the same daemon or files are excluded
  // from the ordinary snapshot. Pre-existing, untouched fixtures keep their mode.
  const after = statRegistry();
  const registryWrite = after && (before?.ino !== after.ino || before.ctimeNs !== after.ctimeNs)
    ? { file: path.relative(W, registryPath), mode: after.isFile() ? (after.mode & 0o7777n).toString(8) : "not a file" }
    : undefined;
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
    registryWrite,
    registryUnchanged: c.refusal ? registry() === previous : undefined,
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

function registryModeOnly(diff, rust) {
  if (diff.file !== rust.registryWrite?.file || rust.registryWrite.mode !== "600") return false;
  const prefix = `[${(0o666 & ~process.umask()).toString(8)}] `;
  return diff.node.startsWith(prefix) && diff.rust === `[600] ${diff.node.slice(prefix.length)}`;
}

const results = [];
const cases = allCases(ctx);
const rows = cases.map(c => plan(`${c.name}: gmax ${c.argv.join(" ")}`,
  { argv: c.argv, ask: c.ask, contract: c.contract, refusal: c.refusal, gemmaRefusal: c.gemmaRefusal }));
const expectationChecks = [doctorExpectation, guidanceExpectation, droidExpectation, adapterExpectation, lifecycleExpectation];

function nativeMisses(c, rust) {
  const misses = [];
  if (rust.registryWrite && rust.registryWrite.mode !== "600") misses.push("registry permissions");
  if (rust.code !== (c.refusal ? 1 : 0) || rust.signal) misses.push("exit");
  if (rust.handoffs.length) misses.push("Node handoff");
  if (c.refusal) {
    if (!rust.registryUnchanged) misses.push("changed registry");
    if (!rust.stderr.includes(c.refusal)) misses.push("refusal");
    return misses;
  }
  const expected = c.contract;
  for (const stream of ["stdout", "stderr"])
    if (stream in expected && rust[stream] !== expected[stream]) misses.push(stream);
  for (const line of expected.lines ?? [])
    if (!rust.stdout.split("\n").includes(line)) misses.push(line);
  const read = file => fs.readFileSync(path.join(ctx.home, file), "utf8");
  if (expected.settings && !isDeepStrictEqual(JSON.parse(read(".factory/settings.json")), expected.settings))
    misses.push("Droid settings");
  for (const file of expected.absent ?? [])
    if (fs.existsSync(path.join(ctx.home, file))) misses.push(file);
  if (expected.plugin) {
    const plugin = read(".config/opencode/plugins/gmax.ts");
    for (const snippet of expected.plugin) if (!plugin.includes(snippet)) misses.push(snippet);
  }
  return misses;
}

for (const [i, c] of cases.entries()) {
  const { label, selected, id } = rows[i];
  if (!selected) continue;
  function record(observation) {
    const result = { id, ...observation };
    fs.appendFileSync(path.join(OUT, "observations.ndjson"), JSON.stringify(result) + "\n");
    results.push(result);
  }
  let node, rust;
  try {
    if (c.refusal || c.contract) {
      rust = await runSide("rust", c);
      const misses = nativeMisses(c, rust);
      console.log(`${misses.length ? "DIFF" : "independent"}  ${label}${misses.length ? "  " + misses.join(", ") : ""}`);
      record({ label, same: !misses.length, intended: c.refusal ?? c.name, misses, rust });
      continue;
    }
    node = await runSide("node", c);
    rust = await runSide("rust", c);
  } catch (e) {
    record({ label, same: null, intended: c.refusal ?? (c.contract ? c.name : undefined), error: String(e) });
    console.log(`DIFF  ${label}  harness(${e.message})`);
    continue;
  }
  const expected = c.handoffs ?? [];
  const unexpected = rust.handoffs.filter((h) => !expected.some((e) => h.includes(e)));
  const fileDiffs = diffFiles(node.files, rust.files);
  // Retain raw differences. Only a verified mode change on an otherwise
  // identical projects.json can be separated from other file expectations.
  const otherFiles = fileDiffs.filter(diff => !registryModeOnly(diff, rust));
  const privateRegistry = otherFiles.length !== fileDiffs.length;
  const stderrSame = c.uncaught
    ? rust.stderr.split("\n").filter(Boolean).every((line) => node.stderr.split("\n").includes(line))
    : node.stderr === rust.stderr;
  const outSame = node.stdout === rust.stdout && stderrSame && node.code === rust.code && !node.signal && !rust.signal;
  // A case's `expect` is text both sides' stdout must hold, for a bug both share.
  const missed = c.expect ? Object.entries({ node, rust }).filter(([, r]) => !r.stdout.includes(c.expect)).map(([s]) => s) : [];
  if (rust.registryWrite && rust.registryWrite.mode !== "600") missed.push("registry permissions");
  if (c.gemmaRefusal) {
    // The pin also warns that it will fall back to CPU. Neither client
    // can run this profile here. Node respawns idle workers, so compare
    // the refusal and each failed file, not stack traces or spawn counts.
    const code = c.argv[0] === "skeleton" ? 0 : 1;
    for (const [side, run] of Object.entries({ node, rust })) {
      if (run.code !== code || run.signal) missed.push(side + " exit");
      if (!run.stderr.includes("Error: Gemma requires Apple Silicon GPU")) missed.push(side + " refusal");
      const failed = [...run.stderr.matchAll(/^\[sync\] Failed to process (.+?): (?:Error: )?Worker (?:exited unexpectedly|respawn limit reached)/gm)];
      if (!isDeepStrictEqual(failed.map(m => m[1]).sort(), ["README.md", "src/a.ts", "src/deep/b.py"]))
        missed.push(side + " failed files");
    }
    if (/using CPU embeddings|falling back to CPU/i.test(rust.stderr)) missed.push("false CPU fallback");
    if (node.stdout !== rust.stdout) missed.push("stdout");
    const same = !missed.length && !otherFiles.length && !unexpected.length;
    record({ label, same, intended: "Unsupported Gemma profile cannot fall back to CPU", outSame,
      missed, unexpected, fileDiffs, node: { ...node, files: undefined }, rust: { ...rust, files: undefined } });
    console.log(`${same ? "intended" : "DIFF"}  ${label}  ${missed.join(", ")}`);
    continue;
  }
  const validators = [];
  const expectationMisses = [];
  const observation = { c, ctx, node, rust, fileDiffs: otherFiles, reference, candidate, bin, W };
  for (const validate of expectationChecks) {
    try {
      const expectation = validate(observation);
      if (expectation === null) continue;
      if (typeof expectation?.reason !== "string" || !expectation.reason || !Array.isArray(expectation.misses))
        throw new Error("invalid expectation result");
      validators.push({ name: validate.name, reason: expectation.reason });
      expectationMisses.push(...expectation.misses);
    } catch (error) {
      expectationMisses.push(`${validate.name}: ${error}`);
    }
  }
  if (validators.length > 1)
    expectationMisses.push(`overlapping expectations: ${validators.map(v => v.name).join(", ")}`);

  const filesSame = fileDiffs.length === 0;
  const expectedFailure = privateRegistry && !outSame && registryFailureMatches(c, node, rust);
  const same = !node.signal && !rust.signal && !unexpected.length && !missed.length && !expectationMisses.length &&
    (validators.length === 1 || ((outSame || expectedFailure) && !otherFiles.length));
  const differs = !filesSame || node.stdout !== rust.stdout || node.stderr !== rust.stderr || node.code !== rust.code;
  const reasons = validators.map(v => v.reason);
  if (privateRegistry) reasons.push("Owner-only project registry (0600)");
  if (expectedFailure) reasons.push("In-process index failure diagnostics");
  const intended = same && differs ? reasons.join(" + ") : undefined;
  record({ label, same, intended, outSame, filesSame, unexpected, missed, fileDiffs,
    ...(expectationMisses.length && { expectationMisses }),
    node: { ...node, files: undefined }, rust: { ...rust, files: undefined } });
  const why = [!outSame && `out(exit node=${node.code} rust=${rust.code})`, fileDiffs.length && `files(${fileDiffs.map((d) => d.file).join(",")})`,
    unexpected.length && `node-handoff(${unexpected.join(" | ")})`, missed.length && `expect(${missed.join(",")} lacks ${c.expect})`,
    expectationMisses.length && `expectation(${expectationMisses.join(", ")})`].filter(Boolean).join(" ");
  const status = same ? (intended ? "intended" : "same") : "DIFF";
  console.log(`${status}  ${label}${same ? "" : `  ${why}`}`);
}
const selectedRows = rows.filter(r => r.selected);
for (const [i, result] of results.entries()) {
  const row = selectedRows[i];
  if (row.label !== result.label) throw new Error("Result order mismatch");
  result.id = row.id;
  row.status = result.same === null ? "uncovered" : !result.same ? "failed" : result.intended ? (result.node ? "intended" : "independent") : "equal";
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
finish();
const diff = results.filter((r) => !r.same).length;
const paired = results.filter(r => !r.intended);
const fileCases = paired.filter((r) => r.filesSame).length;
console.log(`\n${paired.filter(r => r.same).length} of ${paired.length} comparisons matched, ${results.length - paired.length} independent or intended checks, ${diff} total failures (output ${paired.filter((r) => r.outSame).length}, files ${fileCases}); results in ${path.join(OUT, "results.json")}`);
process.exit(diff ? 1 : 0);
