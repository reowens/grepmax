#!/usr/bin/env node
// `gmax serve` through Node's CLI (dist/bin.js, built from the pinned checkout) and
// through the Rust binary called as `gmax`, each on the same scratch home and
// its own free loopback port, compared byte for byte: stdout, stderr, the exit
// code or signal, every raw HTTP response (status line, headers, body; only
// `Date` masked), whether the server closed the connection, servers.json
// while serving and after, the background log, and each line a fake daemon
// received.
//
//   node crates/gmaxd/check/cli/serve/serve.mjs --reference <checkout> --payload <platform-root> --rust <gmaxd> --out <dir> [--only <substring>]
//
// Phases:
//   cli    help, option errors, refusals, `serve status`, `serve stop`
//   down   no daemon, autostart off or GMAX_NO_DAEMON=1
//   fake   a fake daemon on the scratch socket: routes, bad input, every
//          daemon error, startup failures, SIGTERM, ports, the idle
//          shutdown, --background (exactly 1 process, -b in a group too)
//   real   the Rust daemon (`gmaxd serve`) on a copy of /tmp/gmax-ipc-contract
// The fake phase also runs `gmax search` against a stub HTTP server this
// script registers for the repo, comparing each request it received.
// A case with `intended` differs from Node on purpose (Node throws, or would
// signal a process group): Rust's output, exit and servers.json are checked
// against the case's expectation, and Node runs only where that is safe.
// `--out` must be under /tmp and short: the daemon's socket path has a
// length limit. Masked: pids, ports (as <P+n> from the side's base port),
// startTime and Date. Shutdown time is kept as a bucket (fast, about 5 s).
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as nodeHttp from "node:http";
import * as net from "node:net";
import * as path from "node:path";

import { comparison, copyStore, nodeIsolationFlag, requireReferenceLoaded, stopDaemon } from "../inputs.mjs";
const { OUT, FIXTURE, RUST, ORT_LIB, VERSION, NODE_ENTRY, sideEnv, plan, finish } =
  comparison("serve", import.meta.url);
if (!OUT.startsWith("/tmp/") || OUT.length > 40) {
  console.error("refusing: --out must be under /tmp and at most 40 characters");
  process.exit(2);
}

const home = path.join(OUT, "h");
const data = path.join(OUT, "d");
const realData = path.join(OUT, "f");
const repo = path.join(OUT, "r");
const neutral = path.join(OUT, "n");
const bin = path.join(OUT, "b");
const nodeCalls = path.join(OUT, "node-calls.log");
const fixtureRepo = path.join(FIXTURE, "repo");
for (const d of [home, path.join(home, ".gmax"), neutral, bin]) fs.mkdirSync(d, { recursive: true });
function makeRepo() {
  for (const d of [".git", "src", "tests"]) fs.mkdirSync(path.join(repo, d), { recursive: true });
  fs.writeFileSync(path.join(repo, "src", "a.ts"), "export const a = 1;\n");
  fs.symlinkSync("/etc", path.join(repo, "escape"));
  fs.symlinkSync(path.join(repo, "src"), path.join(repo, "inner"));
}
makeRepo();
copyStore(realData);
for (const f of ["daemon.sock", "daemon.pid", "daemon.lock", "LOCK"]) fs.rmSync(path.join(realData, f), { force: true });
for (const d of ["models", "grammars"]) fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", d), path.join(home, ".gmax", d));
fs.symlinkSync(RUST, path.join(bin, "gmax"));
fs.writeFileSync(
  path.join(bin, "node-logged"),
  `#!/bin/sh\nprintf '%s\\n' "$*" >> '${nodeCalls.replaceAll("'", "'\\''")}'\nexec '${process.execPath.replaceAll("'", "'\\''")}' "$@"\n`,
  { mode: 0o755 },
);

function envFor(c, side, gmaxHome) {
  const env = {
    PATH: `${path.dirname(process.execPath)}:/usr/bin:/bin`,
    LANG: process.env.LANG ?? "C.UTF-8",
    HOME: home,
    GMAX_HOME: gmaxHome,
    GMAX_NO_AUTOSTART: "1",
    GMAX_EMBED_MODE: "cpu",
    GMAX_WORKER_THREADS: "1",
    GMAX_LLM_MODEL: path.join(OUT, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(OUT, "no-llama-server"),
    GMAX_LLM_PORT: "9",
    GMAX_BOUNDED_FIRST_DELAY_MS: "3600000",
    ...sideEnv(side),
    ...(side === "rust" ? { GMAX_NODE: path.join(bin, "node-logged") } : {}),
    ...(c.env ?? {}),
  };
  for (const [k, v] of Object.entries(env)) if (v === undefined) delete env[k];
  return env;
}

// --- Fake daemon ------------------------------------------------------------

const PING = { ok: true, ready: true, capabilities: { perFileSearch: 1, watchLeases: true } };
const DONE = '{"type":"progress","phase":"check"}\n{"type":"done","ok":true}\n';
const RESULTS = { ok: true, data: [{ path: `${repo}/src/a.ts`, metadata: { path: `${repo}/src/a.ts` }, score: 0.5, startLine: 1, content: "export const a = 1;" }, { path: `${repo}/src/b.ts`, metadata: { path: `${repo}/src/b.ts` }, score: 1.0, n: 1e21, m: 1.5e-7 }] };
const STATS = { ok: true, root: repo, chunks: 12, files: 3, status: "indexed", score: 2.0 };

function defaultReply(m) {
  if (m.cmd === "ping") return PING;
  if (m.cmd === "ensure-project") return DONE;
  if (m.cmd === "search") return RESULTS;
  if (m.cmd === "project-stats") return STATS;
  return { ok: false, error: "unknown command" };
}

function fakeDaemon(socket, modes) {
  const lines = [];
  const sockets = new Set();
  const state = { reply: null };
  const server = net.createServer((s) => {
    sockets.add(s);
    s.on("close", () => {
      sockets.delete(s);
      lines.push("<closed>");
    });
    s.on("error", () => {});
    let buf = "";
    s.on("data", (d) => {
      buf += d;
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        lines.push(line);
        let msg = {};
        try {
          msg = JSON.parse(line) ?? {};
        } catch {}
        const pick = state.reply?.[msg.cmd] ?? modes?.[msg.cmd];
        const reply = pick === undefined ? defaultReply(msg) : typeof pick === "function" ? pick(msg) : pick;
        if (reply === "close") s.end();
        else if (reply === "silent") {
        } else if (typeof reply === "string") s.write(reply);
        else if (reply.delayed) setTimeout(() => !s.destroyed && s.write(`${JSON.stringify(defaultReply(msg))}\n`), reply.delayed);
        else s.write(`${JSON.stringify(reply)}\n`);
      }
    });
  });
  fs.rmSync(socket, { force: true });
  return new Promise((resolve) =>
    server.listen(socket, () =>
      resolve({
        lines,
        state,
        close: () =>
          new Promise((r) => {
            for (const s of sockets) s.destroy();
            server.close(() => {
              fs.rmSync(socket, { force: true });
              r();
            });
          }),
      }),
    ),
  );
}

// --- Real daemon ------------------------------------------------------------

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
      if (nl >= 0) { try { done(JSON.parse(buf.slice(0, nl))); } catch { done(null); } }
    });
    s.on("error", () => done(null));
  });
}

async function startRealDaemon() {
  const log = fs.openSync(path.join(OUT, "daemon.log"), "a");
  const child = spawn(
    RUST,
    [
      "serve", "--store", path.join(realData, "lancedb"), "--socket", path.join(realData, "daemon.sock"),
      "--models", path.join(home, ".gmax", "models"), "--ort-lib", ORT_LIB,
      "--meta", path.join(realData, "cache", "meta.lmdb"), "--control", "1", "--daemon-version", VERSION,
    ],
    { argv0: "gmaxd", cwd: OUT, env: envFor({ env: { GMAX_NO_AUTOSTART: undefined } }, "rust", realData), stdio: ["ignore", log, log] },
  );
  fs.closeSync(log);
  let failure;
  child.once("error", error => { failure = error; });
  const deadline = Date.now() + 60_000;
  while (!failure && child.exitCode === null && child.signalCode === null && Date.now() < deadline) {
    const r = await ping(path.join(realData, "daemon.sock"));
    if (r?.ok && r.ready !== false) return child;
    await sleep(250);
  }
  await stopDaemon(child);
  throw failure ?? new Error(`daemon did not become ready; see ${path.join(OUT, "daemon.log")}`);
}

// --- HTTP -------------------------------------------------------------------

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/// The complete responses in `buf`, or -1 while one is still arriving.
function responsesIn(buf, head) {
  let at = 0;
  let count = 0;
  for (;;) {
    const end = buf.indexOf("\r\n\r\n", at);
    if (end < 0) return { count, rest: at < buf.length };
    const header = buf.subarray(at, end).toString("latin1");
    const status = Number(header.split(" ")[1]);
    const len = /\r\ncontent-length: *(\d+)/i.exec(header);
    if (status === 100) {
      at = end + 4;
      continue;
    }
    if (!len) return { count, rest: true, unbounded: true };
    const bodyEnd = end + 4 + (head ? 0 : Number(len[1]));
    if (buf.length < bodyEnd) return { count, rest: true };
    at = bodyEnd;
    count++;
  }
}

/// Sends `r.send` (a string, a Buffer, or a list of them with `r.gap` ms
/// between) and reads until `r.count` responses are complete (default 1) and
/// 150 ms more, or the server closes, or `r.timeout` (default 3 s).
function http(port, r) {
  return new Promise((resolve) => {
    const s = net.createConnection({ host: "127.0.0.1", port });
    const chunks = [];
    let closed = false;
    let finished = false;
    const finish = (how) => {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      s.destroy();
      const text = Buffer.concat(chunks).toString("utf8").replace(/\r\nDate: [^\r]*/g, "\r\nDate: <date>");
      resolve(`${text}\n[${closed ? "closed by server" : how}]`);
    };
    const timer = setTimeout(() => finish("open at timeout"), r.timeout ?? 3000);
    let settle = null;
    s.on("data", (d) => {
      chunks.push(d);
      const got = responsesIn(Buffer.concat(chunks), r.head);
      if (!r.untilClose && got.count >= (r.count ?? 1) && !settle) settle = setTimeout(() => finish("open"), 150);
    });
    s.on("close", () => {
      closed = true;
      finish("closed by server");
    });
    s.on("error", (e) => {
      chunks.push(Buffer.from(`<${e.code}>`));
    });
    s.on("connect", async () => {
      const parts = Array.isArray(r.send) ? r.send : [r.send];
      for (const [i, p] of parts.entries()) {
        if (i) await sleep(r.gap ?? 100);
        if (!s.destroyed) s.write(p);
      }
      if (r.halfClose) s.end();
    });
  });
}

const get = (url, extra = "") => `GET ${url} HTTP/1.1\r\nHost: x\r\n${extra}\r\n`;
const post = (body, extra = "") => {
  const b = Buffer.isBuffer(body) ? body : Buffer.from(body);
  return Buffer.concat([Buffer.from(`POST /search HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: ${b.length}\r\n${extra}\r\n`), b]);
};
const search = (obj, extra) => post(JSON.stringify(obj), extra);

// A per-project server for `gmax search`: each request's method, target,
// content type and body is recorded; `spec.health` and `spec.search` are
// `{status, body, chunked}` or "close".
const STUB_RESULTS = [
  { path: `${OUT}/r/src/a.ts`, metadata: { path: `${OUT}/r/src/a.ts` }, score: 0.9, startLine: 1, endLine: 1, content: "export const a = 1;", role: "DEFINITION", defined_symbols: ["a"] },
  { path: `${OUT}/r/src/b.ts`, metadata: { path: `${OUT}/r/src/b.ts` }, score: 0.4, startLine: 3, endLine: 4, content: "const b = 2;\nexport { b };" },
];
function httpStub(port, spec) {
  const lines = [];
  const sockets = new Set();
  const server = nodeHttp.createServer((req, res) => {
    let body = "";
    req.on("data", (d) => (body += d));
    req.on("end", () => {
      lines.push(`${req.method} ${req.url} ${req.headers["content-type"] ?? "-"} ${body}`);
      const health = req.url === "/health";
      const r = (health ? spec.health : spec.search) ?? { body: health ? { ok: true, capabilities: { perFileSearch: 1, historySearch: 1 } } : { results: STUB_RESULTS } };
      if (r === "close") return req.socket.destroy();
      const text = typeof r.body === "string" ? r.body : JSON.stringify(r.body);
      const headers = { "Content-Type": "application/json", Connection: "close" };
      if (!r.chunked) headers["Content-Length"] = Buffer.byteLength(text);
      res.writeHead(r.status ?? 200, headers);
      if (r.chunked) res.write(text.slice(0, 5));
      res.end(r.chunked ? text.slice(5) : text);
    });
  });
  server.on("connection", (s) => {
    sockets.add(s);
    s.on("close", () => sockets.delete(s));
  });
  return new Promise((resolve) =>
    server.listen(port, "127.0.0.1", () =>
      resolve({
        lines,
        close: () =>
          new Promise((r) => {
            for (const s of sockets) s.destroy();
            server.close(() => r());
          }),
      }),
    ),
  );
}

// --- Ports and processes ----------------------------------------------------

function portFree(port) {
  return new Promise((resolve) => {
    const srv = net.createServer();
    srv.once("error", () => resolve(false));
    srv.listen(port, "127.0.0.1", () => srv.close(() => resolve(true)));
  });
}

let nextBase = 30000 + Math.floor(Math.random() * 20000);
async function freeBase() {
  for (;;) {
    const base = nextBase;
    nextBase += 20;
    if (nextBase > 60000) nextBase = 30000;
    let ok = true;
    for (let p = base; p < base + 12 && ok; p++) ok = await portFree(p);
    if (ok) return base;
  }
}

function hold(ports) {
  return Promise.all(
    ports.map(
      (p) =>
        new Promise((resolve) => {
          const srv = net.createServer((s) => s.destroy());
          srv.listen(p, "127.0.0.1", () => resolve(srv));
        }),
    ),
  );
}

const alive = (pid) => fs.existsSync(`/proc/${pid}`) && !/^State:\s+Z/m.test(safeRead(`/proc/${pid}/status`));
function safeRead(p) {
  try {
    return fs.readFileSync(p, "utf8");
  } catch {
    return "";
  }
}

// Every process with GMAX_HOME set to a scratch home, except the real
// daemon: background servers and anything they left.
async function stopScratchProcesses(keep = []) {
  const marks = [`\0GMAX_HOME=${data}\0`, `\0GMAX_HOME=${realData}\0`];
  const owned = pid => marks.some(mark => `\0${safeRead(`/proc/${pid}/environ`)}`.includes(mark));
  const pids = [];
  for (const d of fs.readdirSync("/proc")) {
    if (!/^\d+$/.test(d) || Number(d) === process.pid || keep.includes(Number(d))) continue;
    if (owned(d)) pids.push(Number(d));
  }
  for (const pid of pids) {
    try {
      if (owned(pid)) process.kill(pid, "SIGKILL");
    } catch {}
  }
  if (pids.length && !await waitFor(() => !pids.some(owned), 5000))
    throw new Error("Scratch processes did not exit");
}

async function waitFor(pred, ms) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (await pred()) return true;
    await sleep(50);
  }
  return false;
}

// Processes on the case's scratch home, the real daemon aside: a background
// start leaves exactly 1.
function scratchProcesses(gmaxHome, keep = []) {
  const mark = `\0GMAX_HOME=${gmaxHome}\0`;
  return fs.readdirSync("/proc").filter((d) => /^\d+$/.test(d) && Number(d) !== process.pid && !keep.includes(Number(d)) && `\0${safeRead(`/proc/${d}/environ`)}`.includes(mark)).length;
}

// A background start that never registers may be a child backgrounding
// itself again, each too short-lived to kill. Removing its working folder
// makes the next spawn fail; then the case fails.
async function stopRespawning(cwd, gmaxHome) {
  const keep = realDaemon ? [realDaemon.pid] : [];
  if (cwd.startsWith(`${OUT}/`)) {
    fs.rmSync(cwd, { recursive: true, force: true });
    await waitFor(() => scratchProcesses(gmaxHome, keep) === 0, 10_000);
    if (cwd === repo) makeRepo();
    else fs.mkdirSync(cwd, { recursive: true });
  } else {
    await waitFor(async () => {
      await stopScratchProcesses(keep);
      return scratchProcesses(gmaxHome, keep) === 0;
    }, 10_000);
  }
  throw new Error(`background start registered no server; ${scratchProcesses(gmaxHome, keep)} scratch processes left`);
}

function readServers(dir) {
  const p = path.join(dir, "servers.json");
  return fs.existsSync(p) ? fs.readFileSync(p, "utf8") : "<absent>";
}

function sleeper() {
  const child = spawn("sleep", ["120"], { stdio: "ignore", detached: true });
  child.unref();
  return child.pid;
}

// --- Cases ------------------------------------------------------------------

const H = (extra) => ({ send: get("/health", extra) });
const S = (obj, more = {}) => ({ send: search(obj), ...more });
const entry = (pid, port, root) => ({ pid, port, projectRoot: root, startTime: 1 });

const cases = [];
const add = (c) => cases.push(c);

// cli: nothing listens; each run ends by itself.
for (const argv of [
  ["serve", "--help"], ["serve", "-h"], ["help", "serve"], ["serve", "status", "--help"], ["serve", "stop", "--help"],
  ["serve", "--bogus"], ["serve", "extra"], ["serve", "-p"], ["serve", "status", "extra"], ["serve", "stop", "--bogus"],
  ["serve", "-p", "abc"], ["serve", "-p", "0"], ["serve", "-p", "65536"], ["serve", "-p", "-1"], ["serve", "-p", "0x10"],
  ["serve", "-p", ""], ["serve", "--port=99999"], ["serve", "--cpu"], ["serve", "-p", "abc", "--cpu"],
  ["serve", "--background=true"], ["serve", "-bx"],
]) add({ phase: "cli", argv });
add({ phase: "cli", argv: ["serve", "--help"], env: { GMAX_PORT: "5555" } });
add({ phase: "cli", argv: ["serve", "-p", "x"], env: { GMAX_PORT: "5555" } });
add({ phase: "cli", argv: ["serve"], cwd: home, note: "blocked root" });
add({ phase: "cli", argv: ["serve", "--cpu"], cwd: home });
add({ phase: "cli", argv: ["serve"], cwd: "/" });
add({ phase: "cli", name: "already running", argv: ["serve"], servers: () => [entry(process.pid, 4321, repo)] });
add({ phase: "cli", name: "already running, -b", argv: ["serve", "-b"], servers: () => [entry(process.pid, 4321, repo)] });
add({ phase: "cli", name: "status none", argv: ["serve", "status"] });
add({ phase: "cli", name: "status live and dead", argv: ["serve", "status"], servers: () => [entry(process.pid, 4321, repo), entry(999999, 4322, neutral), entry(process.pid, 4323, "/x y")] });
add({ phase: "cli", name: "status all dead", argv: ["serve", "status"], servers: () => [entry(999999, 1, repo)] });
add({ phase: "cli", name: "status bad json", argv: ["serve", "status"], servers: () => "{nope" });
add({ phase: "cli", name: "stop none", argv: ["serve", "stop"] });
add({ phase: "cli", name: "stop one", argv: ["serve", "stop"], servers: () => [entry(sleeper(), 4321, repo)], killed: true });
add({ phase: "cli", name: "stop other root", argv: ["serve", "stop"], servers: () => [entry(sleeper(), 4321, neutral)] });
add({ phase: "cli", name: "stop all", argv: ["serve", "stop", "--all"], servers: () => [entry(sleeper(), 1, repo), entry(sleeper(), 2, neutral), entry(999999, 3, "/z")], killed: true });
add({ phase: "cli", name: "stop all none", argv: ["serve", "stop", "--all"] });

// down: no daemon.
add({ phase: "down", argv: ["serve", "-p", "{P}"] });
add({ phase: "down", argv: ["serve", "-p", "{P}"], env: { GMAX_NO_DAEMON: "1" } });
add({ phase: "down", argv: ["serve", "-p", "{P}"], env: { GMAX_NO_DAEMON: "1", GMAX_NO_AUTOSTART: undefined } });

// fake: the main request battery on 1 server.
const battery = [
  H(), H("Connection: close\r\n"), { send: "GET /health HTTP/1.0\r\n\r\n" }, { send: "GET /health HTTP/1.0\r\nConnection: keep-alive\r\n\r\n" },
  { send: "HEAD /health HTTP/1.1\r\nHost: x\r\n\r\n", head: true }, { send: "POST /health HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n" },
  { send: get("/health?x=1") }, { send: get("/health/") }, { send: get("/HEALTH") }, { send: get("/nope") }, { send: get("http://x/health") },
  { send: "DELETE /search HTTP/1.1\r\nHost: x\r\n\r\n" }, { send: get("/search") }, { send: "PUT /stats HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\n{}" },
  { send: get("/stats") }, { send: "OPTIONS * HTTP/1.1\r\nHost: x\r\n\r\n" },
  { send: "GET /health HTTP/1.1\r\n\r\n" }, { send: "garbage\r\n\r\n" }, { send: "FOO /health HTTP/1.1\r\nHost: x\r\n\r\n" },
  { send: "GET /health HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n" },
  { send: "GET /health HTTP/1.1\r\nHost: x\r\nContent-Length: abc\r\n\r\n" },
  { send: "GET /health HTTP/2.0\r\nHost: x\r\n\r\n" }, { send: "GET /health HTTP/1.1\r\nHost: x\r\nBad Header\r\n\r\n" },
  { send: get("/health") + get("/nope") + get("/stats"), count: 3 },
  { send: [get("/health"), get("/nope")], count: 2, gap: 200 },
  { send: get("/health", "Connection: close\r\n") + get("/nope"), count: 2 },
  S({ query: "find add" }), S({ query: "  padded \t" }), S({ query: "café ✓  " }),
  { send: "POST /search HTTP/1.1\r\nHost: x\r\n\r\n" }, { send: post("") }, { send: post("   ") }, { send: post("not json") },
  { send: post("[]") }, { send: post("null") }, { send: post("5") }, { send: post('"s"') }, { send: post("{}") },
  { send: post('{"query":"a"} x') }, { send: post('﻿{"query":"a"}') }, { send: post(Buffer.from([0x7b, 0x22, 0x71, 0x75, 0x65, 0x72, 0x79, 0x22, 0x3a, 0x22, 0xff, 0xfe, 0x22, 0x7d])) },
  { send: post('{"query":"dup","query":"second"}') },
  S({ query: "" }), S({ query: "   " }), S({ query: 5 }), S({ query: null }), S({ query: ["a"] }),
  S({ query: "q", limit: 0 }), S({ query: "q", limit: 51 }), S({ query: "q", limit: 50 }), S({ query: "q", limit: 1 }), S({ query: "q", limit: 10.5 }),
  S({ query: "q", limit: "5" }), S({ query: "q", limit: null }), S({ query: "q", limit: -1 }), S({ query: "q", limit: true }),
  { send: post('{"query":"q","limit":10.0}') }, { send: post('{"query":"q","limit":1e1}') }, { send: post('{"query":"q","limit":5E0}') },
  S({ query: "q", maxPerFile: 0 }), S({ query: "q", maxPerFile: 1.5 }), S({ query: "q", maxPerFile: "2" }), S({ query: "q", maxPerFile: null }),
  S({ query: "q", maxPerFile: 2 }), S({ query: "q", maxPerFile: 9007199254740992 }), S({ query: "q", maxPerFile: 9007199254740991 }),
  S({ query: "q", maxPerFile: 0, limit: 0 }), S({ query: "q", limit: 0, path: 5 }),
  S({ query: "q", history: true }), S({ query: "q", history: "true" }), S({ query: "q", history: 1 }), S({ query: "q", history: false }),
  S({ query: "q", path: "src" }), S({ query: "q", path: "src/" }), S({ query: "q", path: "./src/../tests" }), S({ query: "q", path: "../x" }),
  S({ query: "q", path: "/etc" }), S({ query: "q", path: repo }), S({ query: "q", path: `${repo}/src` }), S({ query: "q", path: "" }),
  S({ query: "q", path: "nope/deeper" }), S({ query: "q", path: "escape" }), S({ query: "q", path: "escape/x" }), S({ query: "q", path: "inner" }),
  S({ query: "q", path: 5 }), S({ query: "q", path: null }), S({ query: "q", path: "a\u0000b" }), S({ query: "q", path: "src,tests" }),
  S({ query: "q", in: ["src", "tests"] }), S({ query: "q", in: ["src"] }), S({ query: "q", in: "src" }), S({ query: "q", in: [1] }),
  S({ query: "q", in: [] , path: "src" }), S({ query: "q", in: ["src,tests", " "] }), S({ query: "q", in: ["../x"] }), S({ query: "q", in: ["escape"] }),
  S({ query: "q", in: ["src"], path: "tests" }), S({ query: "q", in: ["src", "tests"], path: "../x" }), S({ query: "q", in: ["src", "tests"], path: "escape" }),
  S({ query: "q", exclude: ["tests"] }), S({ query: "q", exclude: "tests" }), S({ query: "q", exclude: ["../x"] }), S({ query: "q", exclude: [null] }),
  S({ query: "q", file: "a.ts", lang: "ts", role: "DEFINITION" }), S({ query: "q", file: "", lang: "", role: "" }),
  S({ query: "q", file: 5 }), S({ query: "q", lang: [] }), S({ query: "q", role: false }), S({ query: "q", role: null }),
  S({ query: "q", file: 5, path: "../x" }), S({ query: "q", path: "../x", in: 5 }), S({ query: "q", unknown: { deep: [1, 2] } }),
  S({ query: "q", limit: 3, maxPerFile: 1, history: true, path: "src", exclude: ["src/x"], file: "a", lang: "ts", role: "ORCHESTRATION" }),
  { send: get("/health", "Expect: 100-continue\r\n") },
  { send: search({ query: "expect" }, "Expect: 100-continue\r\n") },
  { send: search({ query: "expect" }, "Expect: something-else\r\n") },
  { send: Buffer.concat([Buffer.from("POST /search HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n"), Buffer.from('5\r\n{"que\r\n0b\r\nry":"chunk"\r\n1\r\n}\r\n0\r\n\r\n')]) },
  { send: ["POST /search HTTP/1.1\r\nHost: x\r\nContent-Length: 17\r\n\r\n{\"query\":", "\"slow\"}"], gap: 300 },
  { send: post(`{"query":"big","pad":"${"x".repeat(1_000_100)}"}`), timeout: 5000 },
  { send: post(`{"query":"exact","pad":"${"x".repeat(1_000_000 - 27)}"}`), timeout: 5000 },
  { send: [Buffer.from(`POST /search HTTP/1.1\r\nHost: x\r\nContent-Length: 2000000\r\n\r\n${"x".repeat(1_000_001)}`), Buffer.from(`${"x".repeat(999_999)}`), get("/health")], count: 2, gap: 200, timeout: 5000 },
  { send: "POST /search HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\n{\"query\":", halfClose: true, timeout: 1500 },
  { send: get("/health"), untilClose: true, timeout: 8000, note: "keep-alive idle close" },
];
add({ phase: "fake", name: "battery", argv: ["serve", "-p", "{P}"], requests: battery, stop: "SIGTERM" });
// Bodies JSON.parse reads and serde refuses: a number past f64, a lone
// surrogate, nesting past serde's 128 levels.
const deep = `${"[".repeat(200)}${"]".repeat(200)}`;
add({
  phase: "fake",
  name: "json edges",
  argv: ["serve", "-p", "{P}"],
  requests: [{ send: post('{"query":"q","limit":1e400}') }, { send: post('{"query":"q","x":1e400}') }, { send: post('{"query":"\\ud800"}') }, { send: post(`{"query":"q","x":${deep}}`) }],
  stop: "SIGTERM",
});

// Daemon replies for /search and /stats.
const replies = [
  ...["busy", "rebuilding", "project not registered", "project not watched", "invalid limit", "invalid path", "other", "", 0, false, { a: 1 }, ["x"]].flatMap((error) => [
    { reply: { search: { ok: false, error } }, ...S({ query: "e" }) },
    { reply: { "project-stats": { ok: false, error } }, send: get("/stats") },
  ]),
  { reply: { search: { ok: false, error: null } }, ...S({ query: "e" }) },
  { reply: { search: { ok: false } }, ...S({ query: "e" }) },
  { reply: { "project-stats": { ok: false } }, send: get("/stats") },
  { reply: { "project-stats": { ok: 0, error: "zero" } }, send: get("/stats") },
  { reply: { "project-stats": { ok: "yes", n: 1.0, s: "x", nested: { b: [1.5, null] } } }, send: get("/stats") },
  { reply: { "project-stats": { ok: true } }, send: get("/stats") },
  { reply: { "project-stats": { chunks: 1, ok: true, files: 2 } }, send: get("/stats") },
  { reply: { "project-stats": "close" }, send: get("/stats") },
  { reply: { "project-stats": "not json\n" }, send: get("/stats") },
  { reply: { "project-stats": "null\n" }, send: get("/stats") },
  { reply: { "project-stats": "[1]\n" }, send: get("/stats") },
  { reply: { search: "close" }, ...S({ query: "e" }) },
  { reply: { search: "not json\n" }, ...S({ query: "e" }) },
  { filtered: true, reply: { search: { ok: "yes", data: [1] } }, ...S({ query: "e" }) },
  { reply: { search: { ok: true } }, ...S({ query: "e" }) },
  { reply: { search: { ok: true, data: null } }, ...S({ query: "e" }) },
  { filtered: true, reply: { search: { ok: true, data: [{ path: `${repo}/src/a.ts` }] } }, ...S({ query: "e" }) },
  { filtered: true, reply: { search: { ok: true, data: "str", warnings: ["Full-text search unavailable — results may be less precise", " a\nb ", "a b", 5, "", "a b"] } }, ...S({ query: "e" }) },
  { reply: { search: { ok: true, data: [], warnings: [] } }, ...S({ query: "e" }) },
  { reply: { search: { ok: true, data: [], warnings: "w" } }, ...S({ query: "e" }) },
  { reply: { search: { ok: true, data: [{ metadata: { path: `${repo}/src/a.ts` }, s: 0.1 + 0.2, big: 123456789012345678901234, neg: -0.0, e: 1e-7 }] } }, ...S({ query: "e" }) },
  { reply: { ping: { ok: true, ready: true } }, ...S({ query: "e", maxPerFile: 2 }) },
  { reply: { ping: { ok: true, ready: true, capabilities: { perFileSearch: "1" } } }, ...S({ query: "e", maxPerFile: 2 }) },
  { reply: { ping: { ok: false, error: "busy" } }, ...S({ query: "e", maxPerFile: 2 }) },
  { reply: { ping: "close" }, ...S({ query: "e", maxPerFile: 2 }) },
];
add({ phase: "fake", name: "daemon replies", argv: ["serve", "-p", "{P}"], requests: replies, stop: "SIGTERM" });

// Startup.
add({ phase: "fake", name: "ensure fails", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": '{"type":"done","ok":false,"error":"nope"}\n' } });
add({ phase: "fake", name: "ensure fails no error", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": '{"type":"done","ok":false}\n' } });
add({ phase: "fake", name: "ensure error number", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": '{"type":"done","ok":false,"error":5}\n' } });
add({ phase: "fake", name: "ensure ok:false line", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": '{"ok":false,"error":"refused"}\n' } });
add({ phase: "fake", name: "ensure malformed then done", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": 'junk\n{"type":"heartbeat"}\n{"type":"done","ok":true}\n' }, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "ensure closes", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": "close" } });
add({ phase: "fake", name: "ensure stalls, SIGTERM", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": "silent" }, readyOn: "ensure-project", ready: 300, stop: "SIGTERM" });
add({ phase: "fake", name: "ensure stalls, SIGINT", argv: ["serve", "-p", "{P}"], daemon: { "ensure-project": "silent" }, readyOn: "ensure-project", ready: 300, stop: "SIGINT" });
// The daemon's ping is retried on a timer until shutdown, so the count of
// pings is timing; the set of lines received is compared.
add({ phase: "fake", name: "not ready", argv: ["serve", "-p", "{P}"], daemon: { ping: { ok: true, ready: false } }, ready: 1500, stop: "SIGTERM", ipcSet: true });
add({ phase: "fake", name: "SIGINT", argv: ["serve", "-p", "{P}"], requests: [H()], stop: "SIGINT" });
add({ phase: "fake", name: "SIGTERM, idle keep-alive", argv: ["serve", "-p", "{P}"], requests: [H()], open: H(), stop: "SIGTERM" });
add({ phase: "fake", name: "SIGTERM, search in flight", argv: ["serve", "-p", "{P}"], daemon: { search: "silent" }, open: S({ query: "stuck" }, { timeout: 9000 }), stop: "SIGTERM" });
add({ phase: "fake", name: "SIGTERM, stats in flight", argv: ["serve", "-p", "{P}"], daemon: { "project-stats": "silent" }, open: { send: get("/stats"), timeout: 9000 }, stop: "SIGTERM" });
add({ phase: "fake", name: "SIGTERM, body in flight", argv: ["serve", "-p", "{P}"], open: { send: "POST /search HTTP/1.1\r\nHost: x\r\nContent-Length: 50\r\n\r\n{", timeout: 9000 }, stop: "SIGTERM" });
add({ phase: "fake", name: "client gone mid-search", argv: ["serve", "-p", "{P}"], daemon: { search: { delayed: 600 } }, requests: [{ ...S({ query: "gone" }), timeout: 200 }, { send: get("/health"), delay: 800 }], stop: "SIGTERM" });
add({ phase: "fake", name: "daemon gone after start", argv: ["serve", "-p", "{P}"], requests: [{ dropDaemon: true, send: get("/stats") }, S({ query: "x" })], stop: "SIGTERM" });
add({ phase: "fake", name: "neutral root", argv: ["serve", "-p", "{P}"], cwd: neutral, requests: [S({ query: "q", path: "." })], stop: "SIGTERM" });
add({ phase: "fake", name: "registry dead entry pruned", argv: ["serve", "-p", "{P}"], servers: () => [entry(999999, 1, repo), entry(process.pid, 2, neutral)], requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "registry bad json", argv: ["serve", "-p", "{P}"], servers: () => "{nope", requests: [H()], stop: "SIGTERM" });

// Ports.
add({ phase: "fake", name: "port busy", argv: ["serve", "-p", "{P}"], hold: [0], requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "3 ports busy", argv: ["serve", "--port", "{P}"], hold: [0, 1, 2], requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "10 ports busy", argv: ["serve", "-p", "{P}"], hold: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] });
add({ phase: "fake", name: "port parse leniency", argv: ["serve", "-p", " {P}.9xyz"], requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "GMAX_PORT", argv: ["serve"], env: { GMAX_PORT: "{P}" }, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "privileged port", argv: ["serve", "-p", "80"] });
add({ phase: "fake", name: "--no-idle-timeout", argv: ["serve", "-p", "{P}", "--no-idle-timeout"], requests: [H()], stop: "SIGTERM" });
// Idle shutdown: armed by default, off with --no-idle-timeout.
add({ phase: "fake", name: "idle timeout", argv: ["serve", "-p", "{P}"], env: { GMAX_SERVE_IDLE_TIMEOUT_MS: "500" } });
add({ phase: "fake", name: "idle timeout, activity", argv: ["serve", "-p", "{P}"], env: { GMAX_SERVE_IDLE_TIMEOUT_MS: "3000" }, requests: [H(), { ...H(), delay: 1000 }, { ...H(), delay: 1000 }] });
add({ phase: "fake", name: "idle timeout off", argv: ["serve", "-p", "{P}", "--no-idle-timeout"], env: { GMAX_SERVE_IDLE_TIMEOUT_MS: "500" }, ready: 2500, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "idle timeout bad value", argv: ["serve", "-p", "{P}"], env: { GMAX_SERVE_IDLE_TIMEOUT_MS: "5e2" }, ready: 2500, requests: [H()], stop: "SIGTERM" });

// Background.
add({ phase: "fake", name: "background", argv: ["serve", "-b", "-p", "{P}"], background: true, requests: [H(), S({ query: "bg" })], stop: "SIGTERM" });
add({ phase: "fake", name: "background long flag", argv: ["serve", "-p", "{P}", "--background", "--no-idle-timeout"], background: true, requests: [H()], stop: "SIGTERM" });
// -b inside a short-flag group: the child gets the command line as typed and
// must not background again.
add({ phase: "fake", name: "background in a group", argv: ["serve", "-bp", "{P}"], background: true, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "background in a group, attached port", argv: ["serve", "-bp{P}"], background: true, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "background twice in a group", argv: ["serve", "-bbp", "{P}", "-b"], background: true, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "background fails", argv: ["serve", "-b", "-p", "{P}"], background: true, daemon: { "ensure-project": '{"type":"done","ok":false,"error":"bg nope"}\n' }, bgExit: true });
add({ phase: "fake", name: "background log rotates", argv: ["serve", "-b", "-p", "{P}"], background: true, setup: () => {
  fs.mkdirSync(path.join(data, "logs"), { recursive: true });
  fs.writeFileSync(path.join(data, "logs", "server-r.log"), "x".repeat(5 * 1024 * 1024 + 1));
}, requests: [H()], stop: "SIGTERM" });
add({ phase: "fake", name: "background odd name", argv: ["serve", "-b", "-p", "{P}"], background: true, cwd: path.join(OUT, "o d"), requests: [H()], stop: "SIGTERM" });

// real: the Rust daemon on the fixture.
const realRequests = [
  H(), { send: get("/stats") }, S({ query: "add two numbers" }), S({ query: "calculator total", limit: 3 }),
  S({ query: "format result", maxPerFile: 1 }), S({ query: "math", path: "src" }), S({ query: "math", in: ["src", "tests"] }),
  S({ query: "math", exclude: ["tests"], lang: "py" }), S({ query: "history guide", history: true }), S({ query: "math", role: "DEFINITION", file: "math.ts" }),
  S({ query: "math", path: "../outside" }), S({ query: "zzqx unmatched words", limit: 2 }),
];
const realClients = [["search", "add two numbers"], ["search", "math", "--per-file", "1", "-m", "3", "--plain"], ["search", "calculator total", "--compact"], ["search", "math", "src"]];
add({ phase: "real", name: "fixture", argv: ["serve", "-p", "{P}"], cwd: fixtureRepo, requests: realRequests, clients: realClients, stop: "SIGTERM" });
add({ phase: "real", name: "fixture background", argv: ["serve", "-b", "-p", "{P}"], cwd: fixtureRepo, background: true, requests: [H(), S({ query: "add" })], stop: "SIGTERM" });

// Odd servers.json: Node throws a TypeError (exit 1, a stack trace) on a
// file that is not an array or an entry that is not an object, and treats a
// pid of text, [] (0), 0 or -1 as running. Rust refuses the file with 1 line,
// leaving it as it was, and prunes any pid that is not a whole number from 1.
// Node never runs `serve stop` on those pids: it would signal its own process
// group, or every process.
const registryFile = path.join(data, "servers.json");
const unreadable = `Cannot read the server registry ${registryFile}: it must be a JSON array of server objects.\n`;
const THROWS = "Node throws a TypeError; Rust refuses with 1 line and leaves the file";
for (const body of ["{}", '"str"', "[null]", "5"]) {
  for (const argv of [["serve", "status"], ["serve", "stop"], ["serve", "stop", "--all"], ["serve", "-p", "1"]]) {
    add({ phase: "cli", name: `registry ${body}`, argv, servers: () => body, intended: { reason: THROWS, stderr: unreadable, exit: 1, servers: [body, body] } });
  }
}
add({ phase: "cli", name: "registry [5]", argv: ["serve", "status"], servers: () => "[5]", intended: { reason: "Node prunes an entry that is not an object; the ruling refuses it", stderr: unreadable, exit: 1, servers: ["[5]", "[5]"] } });
add({ phase: "cli", name: "registry pid true", argv: ["serve", "status"], servers: () => '[{"pid":true,"port":1,"projectRoot":"/z"}]' });
for (const [what, pid] of [["text", () => JSON.stringify(String(process.pid))], ["[]", () => "[]"], ["0", () => "0"], ["-1", () => "-1"]]) {
  const body = () => `[{"pid":${pid()},"port":1,"projectRoot":${JSON.stringify(repo)}}]`;
  // signal 0 only, so Node's side is safe to run.
  add({ phase: "cli", name: `registry pid ${what}`, argv: ["serve", "status"], servers: body, intended: { reason: "Node lists a pid it coerces; Rust prunes it", stdout: "No running servers found.\n", stderr: "", exit: 0, servers: ["[]", "[]"] } });
  for (const argv of [["serve", "stop"], ["serve", "stop", "--all"]]) {
    add({
      phase: "cli",
      name: `registry pid ${what}, Rust only`,
      argv,
      servers: body,
      intended: { reason: "Node would signal a coerced pid; never run there", nodeSkip: true, stdout: argv.length === 3 ? "Stopped 0 servers.\n" : `No server found for ${repo}\n`, stderr: "", exit: 0, servers: ["[]", "[]"] },
    });
  }
}
// Node's process.kill refuses a fraction before signalling, so both prune it.
for (const argv of [["serve", "status"], ["serve", "stop"], ["serve", "stop", "--all"]]) {
  add({ phase: "cli", name: "registry pid 1.5", argv, servers: () => `[{"pid":1.5,"port":1,"projectRoot":${JSON.stringify(repo)}}]` });
}

// search: the per-project server answers it.
const SS = (name, argv, stub = {}, more = {}) => add({ phase: "fake", name: `server search, ${name}`, argv: ["search", ...argv], stub, ...more });
SS("text", ["find add"]);
SS("agent", ["find add", "--agent"]);
SS("agent imports explain", ["find add", "--agent", "--imports", "--explain"]);
SS("compact", ["find add", "--compact"]);
SS("compact plain", ["find add", "--compact", "--plain", "--scores"]);
SS("skeleton", ["find add", "--skeleton", "-m", "1"]);
SS("content scores", ["find add", "--content", "--scores"]);
SS("min score", ["find add", "--min-score", "0.5"]);
SS("min score all", ["find add", "--min-score", "2", "--agent"]);
SS("-m text", ["q", "-m", "x"]);
SS("-m 3 and filters", ["q", "-m", "3", "--file", "a.ts", "--lang", "ts", "--role", "DEFINITION", "--exclude", "tests", "--exclude", "x,y"]);
SS("path", ["q", "src"]);
SS("path and --in", ["q", "src", "--in", "tests", "--in", "src,x"]);
SS("empty file filter", ["q", "--file", ""]);
SS("name, symbol and llm ignored", ["q", "--name", "zzz", "--symbol", "--context-for-llm"]);
SS("per file", ["q", "--per-file", "2"]);
SS("per file, no capability", ["q", "--per-file", "2"], { health: { body: { capabilities: { perFileSearch: "1" } } } });
SS("history", ["q", "--history"]);
SS("history, health 500", ["q", "--history"], { health: { status: 500, body: {} } });
SS("history, health null", ["q", "--history"], { health: { body: "null" } });
SS("empty", ["q"], { search: { body: { results: [] } } });
SS("empty agent", ["q", "--agent"], { search: { body: { results: [] } } });
SS("empty compact", ["q", "--compact"], { search: { body: { results: [] } } });
SS("empty skeleton", ["q", "--skeleton"], { search: { body: { results: [] } } });
SS("warnings", ["q"], { search: { body: { results: STUB_RESULTS, warnings: ["Full-text search unavailable — results may be less precise", " a\nb ", 5, "a b"] } } });
SS("warnings agent", ["q", "--agent"], { search: { body: { results: [], warnings: ["w"] } } });
SS("chunked", ["q"], { search: { chunked: true, body: { results: STUB_RESULTS } } });
SS("numbers", ["q", "--agent"], { search: { body: '{"results":[{"path":"' + OUT + '/r/src/a.ts","metadata":{"path":"' + OUT + '/r/src/a.ts"},"score":1e21,"startLine":1.0}]}' } });
SS("BOM", ["q"], { search: { body: '\ufeff{"results":[]}' } });
SS("500", ["q"], { search: { status: 500, body: { results: STUB_RESULTS } } });
SS("201", ["q"], { search: { status: 201, body: { results: STUB_RESULTS } } });
SS("bad json", ["q"], { search: { body: "not json" } });
SS("null body", ["q"], { search: { body: "null" } });
SS("results not array, warnings first", ["q"], { search: { body: { results: "x", warnings: ["printed first"] } } });
SS("null result", ["q"], { search: { body: { results: [null] } } });
SS("closes", ["q"], { search: "close" });
SS("port as text", ["q"], {}, { stubPort: "text" });
SS("port refused", ["q"], {}, { stubPort: "refused" });
SS("port missing", ["q"], {}, { stubPort: "missing" });
SS("other root", ["q"], {}, { stubRoot: neutral });
SS("all projects", ["q", "--all-projects"]);
SS("dead entry pruned", ["q"], {}, { stubExtra: [entry(999999, 1, neutral)] });
add({ phase: "fake", name: "search, dead entry pruned, no server", argv: ["search", "q"], servers: () => [entry(999999, 1, repo)] });
for (const body of ["{}", "[null]"]) {
  add({ phase: "fake", name: `search, registry ${body}`, argv: ["search", "q"], servers: () => body, intended: { reason: THROWS, stderr: unreadable, exit: 1, servers: [body, body] } });
}

// --- Running ----------------------------------------------------------------

function mask(text, base) {
  let t = text;
  if (base) {
    for (let k = 11; k >= 0; k--) t = t.replace(new RegExp(`\\b${base + k}\\b`, "g"), `<P+${k}>`);
  }
  return t
    .replace(/PID: \d+/g, "PID: <pid>")
    .replace(/"pid": \d+/g, '"pid": <pid>')
    .replace(/"startTime": \d+/g, '"startTime": <t>');
}

function bucket(ms) {
  if (ms === null) return "did not exit";
  if (ms < 2500) return "under 2.5 s";
  if (ms < 7500) return "2.5 to 7.5 s";
  return "over 7.5 s";
}

async function runSide(side, c) {
  const gmaxHome = c.phase === "real" ? realData : data;
  if (c.phase !== "real") {
    fs.rmSync(data, { recursive: true, force: true });
    fs.mkdirSync(data, { recursive: true });
  } else {
    fs.rmSync(path.join(realData, "servers.json"), { force: true });
    fs.rmSync(path.join(realData, "logs"), { recursive: true, force: true });
  }
  if (c.cwd && !fs.existsSync(c.cwd)) fs.mkdirSync(c.cwd, { recursive: true });
  c.setup?.();
  const killed = [];
  let fake, stub, child, base, exited;
  let spawnError;
  let held = [], fakeClosed = false;
  let stdout = "", stderr = "", exit = null;
  const out = { http: [], servers: [], logs: {}, clients: [] };
  try {
    if (c.servers) {
      const list = c.servers();
      if (Array.isArray(list)) killed.push(...list.map((s) => s.pid).filter((p) => p !== process.pid && p !== 999999));
      fs.writeFileSync(path.join(gmaxHome, "servers.json"), typeof list === "string" ? list : JSON.stringify(list, null, 2));
    }
    fs.rmSync(nodeCalls, { force: true });
    fake = c.phase === "fake" ? await fakeDaemon(path.join(data, "daemon.sock"), c.daemon) : null;
    base = c.phase === "cli" ? 0 : await freeBase();
    stub = c.stub ? await httpStub(base + 11, c.stub) : null;
    if (stub) {
      const port = c.stubPort === "missing" ? undefined : { text: String(base + 11), refused: base + 10 }[c.stubPort] ?? base + 11;
      const mine = { pid: process.pid, port, projectRoot: c.stubRoot ?? repo, startTime: 1 };
      fs.writeFileSync(path.join(gmaxHome, "servers.json"), JSON.stringify([...(c.stubExtra ?? []), mine], null, 2));
    }
    held = c.hold ? await hold(c.hold.map((k) => base + k)) : [];
    const sub = (a) => a.replaceAll("{P}", String(base));
    const env = envFor({ env: Object.fromEntries(Object.entries(c.env ?? {}).map(([k, v]) => [k, v === undefined ? v : sub(v)])) }, side, gmaxHome);
    const argv = c.argv.map(sub);
    const command = side === "node" ? process.execPath : path.join(bin, "gmax");
    const prefix = side === "node" ? [nodeIsolationFlag, NODE_ENTRY] : [];
    child = spawn(command, [...prefix, ...argv], { cwd: c.cwd ?? repo, env, stdio: ["ignore", "pipe", "pipe"] });
    child.once("error", error => { spawnError = error; });
    child.stdout.on("data", (d) => (stdout += d));
    child.stderr.on("data", (d) => (stderr += d));
    exited = new Promise((r) => child.once("close", (code, signal) => r((exit = { code, signal }))));

    let serverPid = child.pid;
    if (c.background) {
      await Promise.race([exited, sleep(15_000)]);
      if (c.bgExit) {
        await sleep(1500);
      } else {
        const registered = await waitFor(() => {
          try {
            const list = JSON.parse(readServers(gmaxHome));
            const mine = list.find((s) => s.port >= base && s.port < base + 10);
            if (mine) serverPid = mine.pid;
            return !!mine;
          } catch {
            return false;
          }
        }, 15_000);
        if (!registered) await stopRespawning(c.cwd ?? repo, gmaxHome);
        await sleep(500);
        out.procs = scratchProcesses(gmaxHome, realDaemon ? [realDaemon.pid] : []);
      }
    } else if (c.readyOn && fake) {
      // Startup has reached the daemon command named, however slow it is.
      await Promise.race([exited, waitFor(() => fake.lines.some((l) => l.includes(`"cmd":"${c.readyOn}"`)), 15_000)]);
      await sleep(c.ready ?? 0);
    } else if (typeof c.ready === "number") {
      await Promise.race([exited, sleep(c.ready)]);
    } else if (c.requests || c.open || c.stop) {
      await Promise.race([exited, waitFor(() => /listening on/.test(stdout), 15_000)]);
    } else {
      await Promise.race([exited, sleep(20_000)]);
    }
    for (const h of held.splice(0)) h.close();
    out.servers.push(mask(readServers(gmaxHome), base));

    const port = (() => {
      const m = /127\.0\.0\.1:(\d+)/.exec(stdout);
      if (m) return Number(m[1]);
      try {
        return JSON.parse(readServers(gmaxHome)).find((s) => s.port >= base && s.port < base + 10)?.port ?? base;
      } catch {
        return base;
      }
    })();
    // A background start's own process has exited; its server is serverPid.
    const down = () => (c.background ? !alive(serverPid) : !!exit);
    for (const r of c.requests ?? []) {
      if (down()) break;
      if (r.delay) await sleep(r.delay);
      if (fake) fake.state.reply = r.reply ?? null;
      if (r.dropDaemon && fake) { await fake.close(); fakeClosed = true; }
      out.http.push(mask(await http(port, r), base));
    }
    if (fake) fake.state.reply = null;
    // The same side's `gmax search` while this server is registered.
    for (const a of c.clients ?? []) {
      if (down()) break;
      const cl = spawn(command, [...prefix, ...a], { cwd: c.cwd ?? repo, env, stdio: ["ignore", "pipe", "pipe"] });
      let so = "";
      let se = "";
      let error;
      cl.once("error", e => { error = e; });
      cl.stdout.on("data", (d) => (so += d));
      cl.stderr.on("data", (d) => (se += d));
      const closed = new Promise((r) => cl.once("close", (code, signal) => r(code ?? signal)));
      const timer = setTimeout(() => cl.kill("SIGKILL"), 30_000);
      const code = await closed;
      clearTimeout(timer);
      if (error) throw error;
      if (side === "node") requireReferenceLoaded(se, a.join(" "));
      out.clients.push(mask(`$ gmax ${a.join(" ")}\n${so}${se}[exit ${code}]`, base));
    }
    let open = null;
    if (c.open && !down()) {
      open = http(port, c.open);
      await sleep(400);
    }
    if (c.stop && !down() && alive(serverPid)) {
      const t0 = Date.now();
      process.kill(serverPid, c.stop);
      const gone = await waitFor(() => !alive(serverPid), 15_000);
      out.shutdown = bucket(gone ? Date.now() - t0 : null);
    }
    if (open) out.http.push(mask(await open, base));
    if (!c.background || c.bgExit) await Promise.race([exited, sleep(15_000)]);
    out.servers.push(mask(readServers(gmaxHome), base));
    const logs = path.join(gmaxHome, "logs");
    if (fs.existsSync(logs)) {
      for (const f of fs.readdirSync(logs).sort()) {
        const body = fs.readFileSync(path.join(logs, f), "utf8");
        out.logs[f] = body.length > 2000 ? `<${body.length} bytes>` : mask(body, base);
      }
    }
    // A signalled sleeper stays a zombie until this process reaps it, so each
    // is given up to 2 s to go.
    if (c.killed) out.killed = await Promise.all(killed.map(async (p) => ((await waitFor(() => !alive(p), 2000)) ? "gone" : "alive")));
  } finally {
    for (const h of held) h.close();
    for (const pid of killed) {
      try { process.kill(pid, "SIGKILL"); } catch {}
    }
    if (!exit) child?.kill("SIGKILL");
    if (exited) await Promise.race([exited, sleep(5000)]);
    try {
      await stopScratchProcesses(realDaemon ? [realDaemon.pid] : []);
    } finally {
      if (fake && !fakeClosed) await fake.close();
      if (stub) await stub.close();
    }
  }
  if (spawnError) throw spawnError;
  if (side === "node") requireReferenceLoaded(stderr, c.name ?? c.argv.join(" "));
  const handoffs = fs.existsSync(nodeCalls) ? fs.readFileSync(nodeCalls, "utf8").split("\n").filter(Boolean) : [];
  return {
    stdout: mask(stdout, base),
    stderr: mask(stderr, base),
    exit: exit ? `${exit.code ?? exit.signal}` : "running",
    ...out,
    stub: stub ? stub.lines.map((l) => mask(l, base)) : [],
    ipc: fake ? (c.ipcSet ? [...new Set(fake.lines.map((l) => mask(l, base)))].sort() : fake.lines.map((l) => mask(l, base))) : [],
    handoffs,
  };
}

let realDaemon = null;
const results = [];
const label = (c) => `[${c.phase}] ${c.name ? `${c.name}: ` : ""}gmax ${c.argv.join(" ")}${c.env ? ` ${JSON.stringify(c.env)}` : ""}${c.cwd ? ` (cwd ${c.cwd})` : ""}`;
const KEYS = ["stdout", "stderr", "exit", "http", "servers", "logs", "shutdown", "killed", "stub", "clients", "ipc", "handoffs", "procs"];

// An intended difference: Rust's side against the case's expectation.
function intendedMet(c, rust) {
  const want = c.intended;
  const misses = [];
  if (rust.stdout !== (want.stdout ?? "")) misses.push("stdout");
  if (rust.stderr !== want.stderr) misses.push("stderr");
  if (rust.exit !== String(want.exit)) misses.push("exit");
  if (want.servers && JSON.stringify(rust.servers) !== JSON.stringify(want.servers)) misses.push("servers");
  if (rust.handoffs.length) misses.push("handoffs");
  return misses;
}
const rows = cases.map(c => plan(label(c), { requests: c.requests, clients: c.clients, stop: c.stop }));
const observations = new Map();
try {
  for (const side of ["node", "rust"]) {
    if (side === "rust") {
      for (const dir of [realData, data, home, repo, neutral]) fs.rmSync(dir, { recursive: true, force: true });
      fs.mkdirSync(neutral);
      fs.mkdirSync(path.join(home, ".gmax"), { recursive: true });
      for (const d of ["models", "grammars"])
        fs.symlinkSync(path.join(FIXTURE, "home", ".gmax", d), path.join(home, ".gmax", d));
      makeRepo();
      copyStore(realData);
    }
    for (const [i, c] of cases.entries()) {
      const name = label(c);
      if (!rows[i].selected) continue;
      if (c.phase === "real" && !realDaemon) realDaemon = await startRealDaemon();
      let node, rust;
      try {
        if (side === "node") {
          observations.set(i, c.intended?.nodeSkip ? null : await runSide("node", c));
          continue;
        }
        node = observations.get(i);
        if (node?.error) throw node.error;
        rust = await runSide("rust", c);
      } catch (e) {
        if (side === "node") observations.set(i, { error: e });
        else {
          results.push({ label: name, same: null, error: String(e.stack) });
          console.log(`DIFF  ${name}  harness(${e.message})`);
        }
        continue;
      }
      if (c.intended) {
        const misses = intendedMet(c, rust);
        results.push({ label: name, same: misses.length === 0, intended: c.intended.reason, misses, node, rust });
        console.log(`${misses.length ? "DIFF" : "intended"}  ${name}  (${misses.length ? `not as expected: ${misses.join(", ")}` : c.intended.reason})`);
        continue;
      }
      // For malformed rows the pin echoes the input. Rust must remove
      // unverified hits while preserving headers, warnings and framing.
      const filtered = [];
      const expected = { ...node, http: node.http.map((raw, index) => {
        const request = c.requests?.[index];
        if (!request?.filtered) return raw;
        const prefix = JSON.stringify({ results: request.reply.search.data }).slice(0, -1);
        const start = raw.indexOf("\r\n\r\n" + prefix);
        if (start < 0 || !raw.startsWith("HTTP/1.1 200 OK")) throw new Error("Unexpected reference reply for malformed hits");
        filtered.push(index);
        const body = '{"results":[]' + raw.slice(start + 4 + prefix.length);
        const size = Buffer.byteLength(body.split("\n")[0]);
        return raw.slice(0, start + 4).replace(/Content-Length: \d+/, `Content-Length: ${size}`) + body;
      }) };
      const differs = KEYS.filter((k) => JSON.stringify(expected[k]) !== JSON.stringify(rust[k]));
      if ([node.procs, rust.procs].some((n) => n !== undefined && n !== 1)) differs.push("procs not 1");
      if (c.name !== "registry bad json") {
        const requests = (c.requests?.length ?? 0) + Number(!!c.open);
        if ([node, rust].some(run => run.http.length !== requests || run.clients.length !== (c.clients?.length ?? 0)))
          differs.push("incomplete HTTP or client observations");
      }
      const same = differs.length === 0;
      results.push({ label: name, same, differs, node, rust,
        ...(filtered.length && { intended: "Drop results without verified metadata.path", filtered }) });
      console.log(`${same ? "same" : "DIFF"}  ${name}${same ? "" : `  (${differs.join(", ")})`}`);
    }
    await stopDaemon(realDaemon);
    realDaemon = null;
    await stopScratchProcesses();
  }
} finally {
  await stopDaemon(realDaemon);
  await stopScratchProcesses();
}

const selectedRows = rows.filter(r => r.selected);
for (const [i, result] of results.entries()) {
  const row = selectedRows[i];
  if (row.label !== result.label) throw new Error("Result order mismatch");
  result.id = row.id;
  row.status = result.same === null ? "uncovered" : !result.same ? "failed" : result.intended ? "intended" : "equal";
}
fs.writeFileSync(path.join(OUT, "results.json"), `${JSON.stringify(results, null, 1)}\n`);
finish();
const diff = results.filter((r) => !r.same).length;
const intended = results.filter((r) => r.intended);
const compared = results.length - intended.length;
const requests = results.reduce((n, r) => n + (r.node?.http?.length ?? 0), 0);
console.log(
  `\n${compared - results.filter((r) => !r.same && !r.intended).length} of ${compared} cases byte-equal (${requests} HTTP exchanges); ` +
    `${intended.filter((r) => r.same).length} of ${intended.length} intended differences as expected; results in ${path.join(OUT, "results.json")}`,
);
process.exit(diff ? 1 : 0);
