// Shared helpers for the Node against Rust measurements: scratch homes,
// daemon start and stop, the IPC socket, /proc sampling and the load gate.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

export const REPO = path.resolve(new URL("../..", import.meta.url).pathname);
export const HERE = path.join(REPO, "benchmark", "rust-vs-node");
export const DATA = process.env.BENCH_DATA ? path.resolve(process.env.BENCH_DATA) : path.join(HERE, "data");
export const NODE_ENTRY = path.join(REPO, "dist", "bin.js");
export const VERSION = JSON.parse(fs.readFileSync(path.join(REPO, "package.json"), "utf8")).version;
const TICK = 100; // USER_HZ on Linux
const PAGE = 4096;

export function parseArgs(argv) {
  const a = { _: [] };
  for (let i = 0; i < argv.length; i++) {
    if (!argv[i].startsWith("--")) { a._.push(argv[i]); continue; }
    const next = argv[i + 1];
    if (next === undefined || next.startsWith("--")) a[argv[i].slice(2)] = true;
    else a[argv[i].slice(2)] = argv[++i];
  }
  return a;
}

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export const now = () => performance.now();

export function stats(xs) {
  const s = [...xs].filter((x) => Number.isFinite(x)).sort((a, b) => a - b);
  if (!s.length) return null;
  const q = (p) => s[Math.min(s.length - 1, Math.max(0, Math.ceil(p * s.length) - 1))];
  const med = s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2;
  return { n: s.length, min: s[0], median: med, p95: q(0.95), max: s[s.length - 1] };
}

export function append(file, rec) {
  fs.mkdirSync(DATA, { recursive: true });
  fs.appendFileSync(path.join(DATA, file), `${JSON.stringify(rec)}\n`);
}

export function sha(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex").slice(0, 16);
}

export function distHash() {
  const h = createHash("sha256");
  const walk = (d) => {
    for (const e of fs.readdirSync(d, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const p = path.join(d, e.name);
      if (e.isDirectory()) walk(p);
      else if (e.isFile() && p.endsWith(".js")) h.update(p.slice(REPO.length)).update(fs.readFileSync(p));
    }
  };
  walk(path.join(REPO, "dist"));
  return h.digest("hex").slice(0, 16);
}

export function treeFingerprint() {
  const r = spawnSync("git", ["status", "--porcelain"], { cwd: REPO, encoding: "utf8" });
  const head = spawnSync("git", ["rev-parse", "--short=8", "HEAD"], { cwd: REPO, encoding: "utf8" }).stdout.trim();
  return { head, status: createHash("sha256").update(r.stdout).digest("hex").slice(0, 12), dirty: r.stdout.split("\n").filter(Boolean).length };
}

// --- /proc ------------------------------------------------------------------

function readStat(pid) {
  try {
    const s = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
    const close = s.lastIndexOf(")");
    const comm = s.slice(s.indexOf("(") + 1, close);
    const f = s.slice(close + 2).split(" ");
    // f[0] is field 3 (state); utime is field 14, rss field 24.
    return { pid, comm, ppid: Number(f[1]), utime: Number(f[11]), stime: Number(f[12]), cutime: Number(f[13]), cstime: Number(f[14]), rss: Number(f[21]) * PAGE };
  } catch {
    return null;
  }
}

export function allProcs() {
  const out = [];
  for (const d of fs.readdirSync("/proc")) if (/^\d+$/.test(d)) { const s = readStat(Number(d)); if (s) out.push(s); }
  return out;
}

/** CPU seconds (live members plus reaped children) and RSS bytes of a process tree. */
export function treeUsage(root, procs = allProcs()) {
  const kids = new Map();
  for (const p of procs) { if (!kids.has(p.ppid)) kids.set(p.ppid, []); kids.get(p.ppid).push(p); }
  const top = procs.find((p) => p.pid === root);
  if (!top) return null;
  let cpu = 0, rss = 0, n = 0;
  const stack = [top];
  while (stack.length) {
    const p = stack.pop();
    cpu += (p.utime + p.stime + p.cutime + p.cstime) / TICK;
    rss += p.rss;
    n++;
    for (const k of kids.get(p.pid) ?? []) stack.push(k);
  }
  return { cpu, rss, procs: n };
}

export function hwm(pid) {
  try {
    const s = fs.readFileSync(`/proc/${pid}/status`, "utf8");
    const g = (k) => Number((s.match(new RegExp(`${k}:\\s+(\\d+)`)) ?? [])[1] ?? NaN) * 1024;
    return { rss: g("VmRSS"), hwm: g("VmHWM") };
  } catch {
    return { rss: NaN, hwm: NaN };
  }
}

/** Samples a tree every `ms`; stop() returns CPU used and peak tree RSS. */
export function sampler(root, ms = 200) {
  const first = treeUsage(root);
  let last = first, peak = first?.rss ?? 0, peakProcs = first?.procs ?? 0;
  const t = setInterval(() => {
    const u = treeUsage(root);
    if (!u) return;
    last = u;
    if (u.rss > peak) peak = u.rss;
    if (u.procs > peakProcs) peakProcs = u.procs;
  }, ms);
  return {
    stop() {
      clearInterval(t);
      const u = treeUsage(root) ?? last;
      return { cpuS: u.cpu - first.cpu, peakRssMB: Math.max(peak, u.rss) / 2 ** 20, endRssMB: u.rss / 2 ** 20, peakProcs };
    },
  };
}

/** Top CPU users over 1 s, by command name only, excluding the given trees. */
export async function topOthers(exclude = []) {
  const a = new Map(allProcs().map((p) => [p.pid, p]));
  await sleep(1000);
  const b = allProcs();
  const skip = new Set();
  for (const r of exclude) {
    const kids = new Map();
    for (const p of b) { if (!kids.has(p.ppid)) kids.set(p.ppid, []); kids.get(p.ppid).push(p.pid); }
    const st = [r];
    while (st.length) { const x = st.pop(); skip.add(x); st.push(...(kids.get(x) ?? [])); }
  }
  skip.add(process.pid);
  const by = new Map();
  for (const p of b) {
    const o = a.get(p.pid);
    if (!o || skip.has(p.pid)) continue;
    const d = (p.utime + p.stime - o.utime - o.stime) / TICK;
    if (d > 0) by.set(p.comm, (by.get(p.comm) ?? 0) + d);
  }
  return [...by].sort((x, y) => y[1] - x[1]).slice(0, 3).map(([comm, cores]) => ({ comm, cpuPct: Math.round(cores * 100) }));
}

export const load1 = () => Number(fs.readFileSync("/proc/loadavg", "utf8").split(" ")[0]);

/** Waits until the 1-minute load average is under 4, at most `capMs`. */
export async function loadGate(capMs = 600_000, exclude = []) {
  const t0 = Date.now();
  while (load1() >= 4 && Date.now() - t0 < capMs) await sleep(5000);
  return { load1: load1(), gateWaitS: Math.round((Date.now() - t0) / 1000), gatePassed: load1() < 4, top: await topOthers(exclude) };
}

export async function context(exclude = []) {
  return { at: new Date().toISOString(), load1: load1(), top: await topOthers(exclude) };
}

// --- Homes ----------------------------------------------------------------

export const CONFIG = { modelTier: "small", vectorDim: 384, embedMode: "cpu", workerThreads: 4, queryLog: false };
export const DAEMON_ENV = { GMAX_DAEMON_IDLE_TIMEOUT_MS: "0", MALLOC_ARENA_MAX: "2", LANCE_IO_THREADS: "4" };

/**
 * A home for one side and run id under `work`: models and grammars are
 * copies in `work/shared`, express and lodash are this home's own copies in
 * `work/c/<id>`, and the gmax repo is indexed in place (read only).
 */
export function home(work, side, id, rust) {
  const base = path.join(work, "h", id);
  const h = {
    side, id, base,
    HOME: path.join(base, "H"),
    GMAX_HOME: path.join(base, "d"),
    bin: path.join(base, "bin"),
    corpus: path.join(work, "c", id),
    nodeCalls: path.join(base, "node-calls.log"),
  };
  h.sock = path.join(h.GMAX_HOME, "daemon.sock");
  h.roots = { gmax: REPO, express: path.join(h.corpus, "express"), lodash: path.join(h.corpus, "lodash") };
  h.env = {
    ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(GMAX_|VITEST|NODE_ENV|FORCE_COLOR|NO_COLOR|CLAUDE|XDG_)/.test(k))),
    HOME: h.HOME,
    GMAX_HOME: h.GMAX_HOME,
    XDG_CONFIG_HOME: path.join(h.HOME, ".config"),
    XDG_STATE_HOME: path.join(h.HOME, ".local", "state"),
    XDG_CACHE_HOME: path.join(h.HOME, ".cache"),
    TMPDIR: path.join(base, "tmp"),
    PATH: `${h.bin}:/usr/local/bin:/usr/bin:/bin`,
    GMAX_NODE_ENTRY: NODE_ENTRY,
    GMAX_NODE: path.join(h.bin, "node-logged"),
    GMAX_LLM_MODEL: path.join(base, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(base, "no-llama-server"),
    GMAX_LLM_PORT: "9",
    ...DAEMON_ENV,
  };
  h.rust = rust;
  return h;
}

export function setupHome(h, work) {
  fs.rmSync(h.base, { recursive: true, force: true });
  for (const d of [path.join(h.HOME, ".gmax"), h.GMAX_HOME, h.bin, h.env.TMPDIR, h.env.XDG_CONFIG_HOME]) fs.mkdirSync(d, { recursive: true });
  for (const d of ["models", "grammars"]) fs.symlinkSync(path.join(work, "shared", d), path.join(h.HOME, ".gmax", d));
  const config = { ...CONFIG, ...(h.side === "rust" ? { gmaxd: h.rust } : {}) };
  fs.writeFileSync(path.join(h.GMAX_HOME, "config.json"), `${JSON.stringify(config, null, 2)}\n`);
  fs.writeFileSync(path.join(h.bin, "node-logged"), `#!/bin/sh\nprintf '%s\\n' "$*" >> '${h.nodeCalls}'\nexec '${process.execPath}' "$@"\n`, { mode: 0o755 });
  if (h.side === "rust") fs.symlinkSync(h.rust, path.join(h.bin, "gmax"));
  else fs.writeFileSync(path.join(h.bin, "gmax"), `#!/bin/sh\nexec '${process.execPath}' '${NODE_ENTRY}' "$@"\n`, { mode: 0o755 });
  if (Buffer.byteLength(h.sock) > 100) throw new Error(`socket path too long: ${h.sock}`);
}

export function nodeCallCount(h) {
  try { return fs.readFileSync(h.nodeCalls, "utf8").split("\n").filter(Boolean).length; } catch { return 0; }
}

// --- IPC --------------------------------------------------------------------

/** One request; resolves with the last JSON line (the `done` line for streams). */
export function ipc(sock, cmd, { timeoutMs = 60_000, onLine } = {}) {
  return new Promise((resolve) => {
    const s = net.createConnection(sock);
    let buf = "", last = null, settled = false;
    const done = (v) => { if (settled) return; settled = true; clearTimeout(t); s.destroy(); resolve(v); };
    const t = setTimeout(() => done({ ok: false, error: "bench timeout" }), timeoutMs);
    s.on("connect", () => s.write(`${JSON.stringify(cmd)}\n`));
    s.on("data", (d) => {
      buf += d;
      let nl;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        if (!line.trim()) continue;
        try { last = JSON.parse(line); } catch { continue; }
        onLine?.(last);
        if (last.type === "done" || (last.type === undefined && !onLine)) return done(last);
      }
    });
    s.on("end", () => done(last ?? { ok: false, error: "closed" }));
    s.on("error", (e) => done({ ok: false, error: e.code ?? String(e) }));
  });
}

export async function waitReady(sock, deadlineMs = 300_000) {
  const t0 = now();
  while (now() - t0 < deadlineMs) {
    const r = await ipc(sock, { cmd: "ping" }, { timeoutMs: 2000 });
    if (r?.ok && r.ready !== false) return now() - t0;
    await sleep(50);
  }
  return null;
}

/** Starts `gmax watch --daemon` in the foreground as the user unit does; the Rust side execs gmaxd. */
export async function startDaemon(h) {
  for (const f of ["daemon.sock", "daemon.pid"]) fs.rmSync(path.join(h.GMAX_HOME, f), { force: true });
  const log = fs.openSync(path.join(h.base, "daemon.log"), "a");
  const t0 = now();
  const child = spawn(process.execPath, [NODE_ENTRY, "watch", "--daemon"], { cwd: h.HOME, env: h.env, stdio: ["ignore", log, log], detached: true });
  child.unref();
  const exited = new Promise((r) => child.once("exit", (code, sig) => r({ code, sig })));
  const readyMs = await waitReady(h.sock);
  const elapsed = now() - t0;
  if (readyMs === null) throw new Error(`${h.id}: daemon not ready; see its daemon.log`);
  const exe = fs.readlinkSync(`/proc/${child.pid}/exe`);
  const want = h.side === "rust" ? "gmaxd" : "node";
  if (!path.basename(exe).startsWith(want)) throw new Error(`${h.id}: daemon exe is ${path.basename(exe)}, expected ${want}`);
  return { pid: child.pid, readyMs: elapsed, exited, exe: path.basename(exe) };
}

export async function stopDaemon(d, timeoutMs = 90_000) {
  const t0 = now();
  try { process.kill(d.pid, "SIGTERM"); } catch { return 0; }
  const r = await Promise.race([d.exited, sleep(timeoutMs).then(() => null)]);
  if (r === null) { try { process.kill(d.pid, "SIGKILL"); } catch {} }
  return now() - t0;
}

export function run(cmd, args, opts) {
  const t0 = now();
  const r = spawnSync(cmd, args, { encoding: "utf8", maxBuffer: 64 << 20, timeout: 120_000, ...opts });
  return { ms: now() - t0, code: r.status, signal: r.signal, stdout: r.stdout ?? "", stderr: r.stderr ?? "" };
}

export const cores = () => os.cpus().length;
