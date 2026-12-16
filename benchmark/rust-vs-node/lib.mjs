// Shared helpers for the Node against Rust measurements: scratch homes,
// daemon start and stop, the IPC socket, /proc sampling and the load gate.
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { reference } from "../../scripts/reference.cjs";
import { nodeIsolationFlag } from "../../crates/gmaxd/check/cli/inputs.mjs";

export const REPO = path.resolve(new URL("../..", import.meta.url).pathname);
export const HERE = path.join(REPO, "benchmark", "rust-vs-node");
export const DATA = process.env.BENCH_DATA ? path.resolve(process.env.BENCH_DATA) : path.join(HERE, "data");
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
  if (DATA === path.join(HERE, "data")) throw new Error("Set BENCH_DATA to a fresh output directory for this comparison");
  fs.mkdirSync(DATA, { recursive: true });
  fs.appendFileSync(path.join(DATA, file), `${JSON.stringify(rec)}\n`);
}

export function sha(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex").slice(0, 16);
}

export function distHash() {
  return reference().distSha256;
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
    return { pid, comm, ppid: Number(f[1]), utime: Number(f[11]), stime: Number(f[12]), cutime: Number(f[13]), cstime: Number(f[14]), startedTicks: Number(f[19]), rss: Number(f[21]) * PAGE };
  } catch {
    return null;
  }
}

export function allProcs() {
  const out = [];
  for (const d of fs.readdirSync("/proc")) if (/^\d+$/.test(d)) { const s = readStat(Number(d)); if (s) out.push(s); }
  return out;
}

function procFields(pid, file) {
  try {
    const fields = {};
    for (const line of fs.readFileSync(`/proc/${pid}/${file}`, "utf8").split("\n")) {
      const memory = /^(\w+):\s+(\d+) kB$/.exec(line);
      if (memory) fields[memory[1]] = Number(memory[2]);
      const status = /^(Name|State|Threads):\s+(.*)$/.exec(line);
      if (status) fields[status[1]] = status[1] === "Threads" ? Number(status[2]) : status[2];
    }
    return fields;
  } catch (e) {
    return { error: e.code ?? String(e) };
  }
}

/** CPU seconds (live members plus reaped children) and RSS bytes of a process tree. */
export function treeUsage(root, procs = allProcs(), processDetails = false) {
  const kids = new Map();
  for (const p of procs) { if (!kids.has(p.ppid)) kids.set(p.ppid, []); kids.get(p.ppid).push(p); }
  const top = procs.find((p) => p.pid === root);
  if (!top) return null;
  let cpu = 0, rss = 0, n = 0;
  const processes = [];
  const stack = [top];
  while (stack.length) {
    const p = stack.pop();
    cpu += (p.utime + p.stime + p.cutime + p.cstime) / TICK;
    rss += p.rss;
    n++;
    if (processDetails) {
      const status = procFields(p.pid, "status");
      const smapsRollup = procFields(p.pid, "smaps_rollup");
      const sameProcess = readStat(p.pid)?.startedTicks === p.startedTicks;
      processes.push({ pid: p.pid, ppid: p.ppid, comm: p.comm, startedTicks: p.startedTicks,
        rssMB: p.rss / 2 ** 20, role: p.pid === root ? "daemon" : p.comm === "gmax-worker" ? "worker" : "other",
        ...(sameProcess ? { status, smapsRollup } : { exitedDuringSample: true }) });
    }
    for (const k of kids.get(p.pid) ?? []) stack.push(k);
  }
  return { cpu, rss, procs: n, ...(processDetails ? { processes } : {}) };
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
 * copies in `work/shared`. Only scratch project copies may be indexed.
 */
export function home(work, side, id, rust) {
  if (!["node", "rust"].includes(side) || typeof id !== "string" || !/^[A-Za-z0-9_-]+$/.test(id))
    throw new Error("Expected a side and a simple scratch id");
  const baseline = reference();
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
  h.log = path.join(h.base, "daemon.log");
  h.roots = { gmax: path.join(h.corpus, "gmax"), express: path.join(h.corpus, "express"), lodash: path.join(h.corpus, "lodash") };
  h.env = {
    ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(GMAX_|VITEST|NODE_|FORCE_COLOR|NO_COLOR|CLAUDE|XDG_|DBUS_)/.test(k))),
    HOME: h.HOME,
    GMAX_HOME: h.GMAX_HOME,
    XDG_CONFIG_HOME: path.join(h.HOME, ".config"),
    XDG_STATE_HOME: path.join(h.HOME, ".local", "state"),
    XDG_CACHE_HOME: path.join(h.HOME, ".cache"),
    TMPDIR: path.join(base, "tmp"),
    PATH: `${h.bin}:/usr/local/bin:/usr/bin:/bin`,
    ...(side === "node" ? { GMAX_NODE_ENTRY: baseline.entry, GMAX_PACKAGE_ROOT: baseline.root }
      : { GMAX_PACKAGE_ROOT: path.dirname(path.dirname(fs.realpathSync(rust))) }),
    GMAX_NODE: path.join(h.bin, "node-logged"),
    GMAX_LLM_MODEL: path.join(base, "no-model.gguf"),
    GMAX_LLM_BINARY: path.join(base, "no-llama-server"),
    GMAX_LLM_PORT: "9",
    ...DAEMON_ENV,
  };
  h.rust = fs.realpathSync(rust);
  // Match the user's CLI dispatch on each side, including foreground watch.
  h.command = side === "rust" ? [path.join(h.bin, "gmax"), []]
    : [process.execPath, [nodeIsolationFlag, baseline.entry]];
  return h;
}

export function setupHome(h, work) {
  fs.mkdirSync(path.dirname(h.base), { recursive: true });
  fs.mkdirSync(h.base, { mode: 0o700 });
  for (const d of [path.join(h.HOME, ".gmax"), h.GMAX_HOME, h.bin, h.env.TMPDIR, h.env.XDG_CONFIG_HOME]) fs.mkdirSync(d, { recursive: true });
  for (const d of ["models", "grammars"]) fs.symlinkSync(path.join(work, "shared", d), path.join(h.HOME, ".gmax", d));
  fs.writeFileSync(path.join(h.GMAX_HOME, "config.json"), `${JSON.stringify(CONFIG, null, 2)}\n`);
  fs.writeFileSync(path.join(h.bin, "node-logged"), `#!/bin/sh\nprintf '%s\\n' "$*" >> '${h.nodeCalls}'\nexec '${process.execPath}' "$@"\n`, { mode: 0o755 });
  if (h.side === "rust") fs.symlinkSync(h.rust, path.join(h.bin, "gmax"));
  else fs.writeFileSync(path.join(h.bin, "gmax"), `#!/bin/sh\nexec '${process.execPath}' '${reference().entry}' "$@"\n`, { mode: 0o755 });
  if (Buffer.byteLength(h.sock) > 100) throw new Error(`socket path too long: ${h.sock}`);
}

export function setupNodeCleanup(h, prepared, uvPath) {
  if (h.side !== "node" || !prepared || !uvPath || !path.isAbsolute(prepared) || !path.isAbsolute(uvPath))
    throw new Error("Node cleanup requires absolute --cleanup-runtime and --uv paths");
  const source = fs.realpathSync(prepared);
  const uv = fs.realpathSync(uvPath);
  for (const file of [uv, path.join(source, "bin", "python")]) {
    if (!fs.statSync(file).isFile()) throw new Error(`Expected executable: ${file}`);
    fs.accessSync(file, fs.constants.X_OK);
  }
  const project = path.join(reference().root, "lance-maintenance");
  const hash = createHash("sha256")
    .update(fs.readFileSync(path.join(project, "pyproject.toml")))
    .update(fs.readFileSync(path.join(project, "uv.lock")))
    .digest("hex").slice(0, 16);
  const name = `lance-cleanup-${hash}`;
  if (path.basename(source) !== name) throw new Error(`Expected pinned Node cleanup runtime ${name}`);
  const runtimes = path.join(h.HOME, ".gmax", "runtimes");
  const target = path.join(runtimes, name);
  const shim = path.join(h.bin, "uv");
  fs.mkdirSync(runtimes, { mode: 0o700, recursive: true });
  if (!fs.existsSync(shim)) fs.symlinkSync(uv, shim);
  else if (fs.realpathSync(shim) !== uv) throw new Error(`Scratch uv already points elsewhere: ${shim}`);
  if (!fs.existsSync(target)) {
    const copy = fs.mkdtempSync(path.join(runtimes, ".copy-"));
    try {
      fs.cpSync(source, copy, { recursive: true, verbatimSymlinks: true, mode: fs.constants.COPYFILE_FICLONE });
      fs.renameSync(copy, target);
    } finally {
      fs.rmSync(copy, { recursive: true, force: true });
    }
  }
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

async function waitReady(sock, child, deadlineMs = 90_000) {
  const t0 = now();
  while (now() - t0 < deadlineMs) {
    if (child.exitCode !== null || child.signalCode || !child.pid) throw new Error("Daemon exited before readiness");
    const r = await ipc(sock, { cmd: "ping" }, { timeoutMs: 2000 });
    if (r?.ok && r.ready !== false) return now() - t0;
    await sleep(5);
  }
  return null;
}

const owned = new Set();
export async function stopAll() {
  await Promise.all([...owned].map(d => stopDaemon(d)));
}

/** Launch the selected CLI directly. Check the actual executable after ping. */
export async function startDaemon(h) {
  if (fs.existsSync(h.sock)) throw new Error(`Refusing existing socket at ${h.sock}`);
  const log = fs.openSync(h.log, "a");
  const [cmd, argv] = h.command;
  const t0 = now();
  let child;
  try {
    const env = h.side === "rust" ? { ...h.env, GMAX_BENCH_TIMING: "1" } : h.env;
    child = spawn(cmd, [...argv, "watch", "--daemon"], { cwd: h.HOME, env, stdio: ["ignore", log, log], detached: true });
  } finally {
    fs.closeSync(log);
  }
  const d = { pid: child.pid, child };
  d.exited = new Promise(resolve => {
    child.once("error", resolve);
    child.once("exit", resolve);
  });
  owned.add(d);
  try {
    if (await waitReady(h.sock, child) === null) throw new Error("Daemon readiness timed out");
    d.readyMs = now() - t0;
    const exe = fs.readlinkSync(`/proc/${child.pid}/exe`);
    const want = h.side === "rust" ? h.rust : fs.realpathSync(process.execPath);
    if (exe !== want) throw new Error(`Daemon exe is ${exe}, expected ${want}`);
    d.exe = path.basename(exe);
    return d;
  } catch (err) {
    await stopDaemon(d);
    throw new Error(`${h.id}: ${err.message}. See ${h.base}/daemon.log`);
  }
}

export async function stopDaemon(d, timeoutMs = 30_000) {
  if (!owned.delete(d)) return;
  const t0 = now();
  d.stopAt = performance.timeOrigin + t0;
  d.stopOk = false;
  if (d.pid && d.child.exitCode === null && !d.child.signalCode) {
    d.child.kill("SIGTERM");
    const kill = setTimeout(() => d.child.kill("SIGKILL"), timeoutMs);
    try { await d.exited; } finally { clearTimeout(kill); }
    d.stopOk = d.child.signalCode === "SIGTERM" || d.child.exitCode === 0;
  }
  return now() - t0;
}

export function run(cmd, args, opts) {
  const t0 = now();
  const r = spawnSync(cmd, args, { encoding: "utf8", maxBuffer: 64 << 20, timeout: 120_000, ...opts });
  return { ms: now() - t0, code: r.status, signal: r.signal, stdout: r.stdout ?? "", stderr: r.stderr ?? "" };
}

export const cores = () => os.cpus().length;
