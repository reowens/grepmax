#!/usr/bin/env node
// R6-4b acceptance: every plugin hook run through Node
// (plugins/grepmax/hooks/<name>.js) and through `gmaxd hook <name>`, each on
// a fresh scratch home, comparing stdout, stderr, the exit code, the files
// written (the home tree with modes, TMPDIR, the spawn shim's record) and
// every line the fake daemon received.
//
//   node crates/gmaxd/check/cli/hooks/hooks.mjs --rust <gmaxd> --out <dir>
//        [--only <substring>] [--node-only] [--timing <runs>]
//
// Isolation: HOME, GMAX_HOME, TMPDIR and XDG_CONFIG_HOME point into <dir>;
// PATH is <dir>/bin:/usr/bin:/bin, where <dir>/bin/gmax is a shim that only
// records how it was called, so a hook's daemon start never reaches a real
// gmax. The daemon is a fake served from this process.
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as path from "node:path";
import { CASES, CHAINS, TIMING } from "./cases.mjs";

const args = {};
for (let i = 2; i < process.argv.length; i++) {
  const a = process.argv[i];
  if (!a.startsWith("--")) continue;
  const next = process.argv[i + 1];
  if (next === undefined || next.startsWith("--")) args[a.slice(2)] = true;
  else args[a.slice(2)] = process.argv[++i];
}
const GMAX = path.resolve(new URL("../../../../..", import.meta.url).pathname);
const HOOKS = path.join(GMAX, "plugins", "grepmax", "hooks");
const RUST = args.rust ? path.resolve(args.rust) : null;
if (!args.out || (!args["node-only"] && !(RUST && fs.existsSync(RUST)))) {
  console.error("usage: hooks.mjs --rust <gmaxd> --out <dir> [--only <s>] [--node-only] [--timing <runs>]");
  process.exit(2);
}
for (const p of ["/usr/bin/gmax", "/bin/gmax"]) {
  if (fs.existsSync(p)) {
    console.error(`refusing to run: ${p} exists, so the PATH shim would not isolate daemon starts`);
    process.exit(2);
  }
}

// --- Layout -----------------------------------------------------------------

const OUT = path.resolve(args.out);
const L = {
  OUT,
  HOME: path.join(OUT, "h"),
  GDIR: path.join(OUT, "h", ".gmax"),
  SOCK: path.join(OUT, "h", ".gmax", "daemon.sock"),
  TMP: path.join(OUT, "t"),
  REC: path.join(OUT, "r"),
  ALT: path.join(OUT, "x"),
  BIN: path.join(OUT, "bin"),
  W: path.join(OUT, "w"),
};
Object.assign(L, {
  REPO: path.join(L.W, "repo"),
  SUB: path.join(L.W, "repo", "sub"),
  NESTED: path.join(L.W, "repo", "pkg"),
  DOCS: path.join(L.W, "repo", "docs"),
  OTHER: path.join(L.W, "other"),
  PLAIN: path.join(L.W, "plain"),
  QUOTED: path.join(L.W, "qü'\"x"),
});
if (Buffer.byteLength(L.SOCK) > 100) {
  console.error(`--out is too long: the socket path ${L.SOCK} must stay under 100 bytes`);
  process.exit(2);
}

fs.rmSync(OUT, { recursive: true, force: true });
for (const d of [L.BIN, path.join(L.REPO, ".git"), L.SUB, path.join(L.NESTED, ".git"), L.DOCS, path.join(L.OTHER, ".git"), L.PLAIN, path.join(L.QUOTED, ".git"), path.join(OUT, "cfg")])
  fs.mkdirSync(d, { recursive: true });
fs.writeFileSync(
  path.join(L.BIN, "gmax"),
  '#!/bin/sh\n{ echo "argv=$*"; echo "cwd=$(pwd)"; echo "start_only=${GMAX_DAEMON_START_ONLY:-}"; } > "$HOOKS_SPAWN_RECORD/spawn.$$"\n',
  { mode: 0o755 },
);

const BASE_ENV = Object.fromEntries(
  Object.entries(process.env).filter(([k]) => !/^(GMAX_|CLAUDE|XDG_CONFIG_HOME$|TMPDIR$|TMP$|TEMP$|NODE_OPTIONS$)/.test(k)),
);
Object.assign(BASE_ENV, {
  HOME: L.HOME,
  PATH: `${L.BIN}:/usr/bin:/bin`,
  TMPDIR: L.TMP,
  XDG_CONFIG_HOME: path.join(OUT, "cfg"),
  HOOKS_SPAWN_RECORD: L.REC,
});

// --- Helpers the cases use --------------------------------------------------

const ctx = {
  L,
  leaseKey: (session, root) => createHash("sha256").update(JSON.stringify([`session:${session}`, root])).digest("hex"),
  identity: () => {
    const st = fs.statSync(L.SOCK);
    return `${st.dev}:${st.ino}:${st.ctimeMs}`;
  },
  write: (file, data, mode) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, typeof data === "string" || Buffer.isBuffer(data) ? data : JSON.stringify(data), mode ? { mode } : undefined);
  },
  mkdir: (dir) => fs.mkdirSync(dir, { recursive: true }),
  age: (file, ms) => {
    const t = new Date(Date.now() - ms);
    fs.utimesSync(file, t, t);
  },
  leaseDir: () => path.join(L.GDIR, "hook-watch-leases"),
};

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function reset(c) {
  for (const d of [L.HOME, L.TMP, L.REC, L.ALT]) fs.rmSync(d, { recursive: true, force: true });
  for (const d of [L.HOME, L.TMP, L.REC]) fs.mkdirSync(d, { recursive: true });
  if (c.projects !== null) {
    ctx.write(path.join(L.GDIR, "projects.json"), c.projects);
  } else if (c.gmaxDir !== false) {
    fs.mkdirSync(L.GDIR, { recursive: true });
  }
  c.setup?.(ctx);
}

// Files the setup wrote read as old, so a file a hook (re)wrote reads as new.
function ageFiles(dir, now) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const e of entries) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) ageFiles(p, now);
    else if (e.isFile() && fs.statSync(p).mtimeMs > now - 30_000 && fs.statSync(p).mtimeMs <= now + 1000) {
      const t = new Date(now - 60_000);
      fs.utimesSync(p, t, t);
    }
  }
}

function snapshot(t0, t1) {
  const rows = [];
  const walk = (dir, label) => {
    let entries;
    try {
      entries = fs.readdirSync(dir).sort();
    } catch {
      return;
    }
    for (const name of entries) {
      const p = path.join(dir, name);
      if (p === L.SOCK) continue;
      const rel = `${label}/${path.relative(label === "rec" ? L.REC : label === "tmp" ? L.TMP : L.HOME, p)}`;
      const st = fs.lstatSync(p);
      const mode = (st.mode & 0o777).toString(8);
      if (st.isDirectory()) {
        rows.push(`${rel}/ d ${mode}`);
        walk(p, label);
      } else if (st.isFile()) {
        let body = fs.readFileSync(p, "utf8");
        if (label === "home" && rel.includes("/hook-watch-leases/") && rel.endsWith(".json")) body = normalizeLease(body, t0, t1);
        if (label === "rec") {
          rows.push(`rec/spawn f ${body.replace(/\n/g, "|")}`);
          continue;
        }
        const fresh = st.mtimeMs >= t0 - 5 ? "new" : "old";
        // A hook that dies holding the state lock leaves its own pid behind.
        const shown = fresh === "new" ? rel.replace(/\.lock\/\d+$/, ".lock/<hook pid>") : rel;
        // A state file the setup wrote carries that run's own time and socket.
        const setupState = fresh === "old" && rel.includes("/hook-watch-leases/");
        const shownBody = setupState ? "<setup state, unchanged>" : fresh === "old" ? `sha:${createHash("sha256").update(body).digest("hex").slice(0, 12)}` : JSON.stringify(body);
        rows.push(`${shown} f ${mode} ${fresh} ${shownBody}`);
      } else {
        rows.push(`${rel} ${st.isSymbolicLink() ? "l" : "?"} ${mode}`);
      }
    }
  };
  walk(L.HOME, "home");
  walk(L.TMP, "tmp");
  walk(L.REC, "rec");
  return rows.sort();
}

function normalizeLease(body, t0, t1) {
  let state;
  try {
    state = JSON.parse(body);
  } catch {
    return body;
  }
  if (!state || typeof state !== "object") return body;
  let socket = null;
  try {
    socket = ctx.identity();
  } catch {}
  const out = { ...state };
  if (out.daemon === socket) out.daemon = "<socket identity>";
  if (typeof out.renewedAt === "number" && out.renewedAt >= t0 && out.renewedAt <= t1) out.renewedAt = "<during run>";
  return JSON.stringify(out);
}

// --- Fake daemon ------------------------------------------------------------

const PING_OK = { ok: true, ready: true, capabilities: { watchLeases: true } };
const DAEMONS = {
  ok: (m) => (m.cmd === "ping" ? PING_OK : { ok: true }),
  nolease: (m) => (m.cmd === "ping" ? { ok: true, ready: true } : { ok: true }),
  leasefalse: (m) => (m.cmd === "ping" ? { ok: true, ready: true, capabilities: { watchLeases: 0 } } : { ok: true }),
  leasestring: (m) => (m.cmd === "ping" ? { ok: true, ready: true, capabilities: { watchLeases: "yes" } } : { ok: true }),
  okstring: (m) => (m.cmd === "ping" ? { ok: "true", ready: true, capabilities: { watchLeases: true } } : { ok: true }),
  init: () => ({ ok: false, error: "daemon initializing" }),
  watchinit: (m) => (m.cmd === "ping" ? PING_OK : { ok: false, error: "daemon initializing" }),
  watchfail: (m) => (m.cmd === "ping" ? PING_OK : { ok: false, error: "nope" }),
  unwatchfail: (m) => (m.cmd === "unwatch" ? { ok: false, error: "nope" } : m.cmd === "ping" ? PING_OK : { ok: true }),
  slowwatch: (m) => (m.cmd === "ping" ? PING_OK : { delay: 900, body: { ok: true } }),
  slowping: (m) => (m.cmd === "ping" ? { delay: 700, body: PING_OK } : { ok: true }),
  paused: (m) => (m.cmd === "ping" ? { ...PING_OK, service: { mode: "paused" } } : { ok: true }),
  notready: (m) => (m.cmd === "ping" ? { ok: true, ready: false, capabilities: { watchLeases: true } } : { ok: true }),
  legacy: (m) => (m.cmd === "ping" ? { ok: true, capabilities: { watchLeases: true } } : { ok: true }),
  migrating: (m) =>
    m.cmd === "ping" ? { ...PING_OK, embeddingMigrations: [{ root: "/elsewhere" }, { root: L.REPO, filesDone: 3, filesLeft: 7 }] } : { ok: true },
  migcount: (m) => (m.cmd === "ping" ? { ...PING_OK, embeddingMigrations: [{ root: L.REPO, filesDone: null }] } : { ok: true }),
  garbage: () => "not json\n",
  split: (m) => (m.cmd === "ping" ? { chunks: ['{"ok":tr', 'ue,"ready":true,"capabilities":{"watchLeases":true}}\n'] } : { ok: true }),
  nullreply: () => "null\n",
  numreply: () => "5\n",
  close: () => "close",
  silent: () => "silent",
};

function serve(mode) {
  const lines = [];
  const sockets = new Set();
  const server = net.createServer((s) => {
    sockets.add(s);
    s.on("close", () => sockets.delete(s));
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
        const reply = DAEMONS[mode](msg);
        if (reply === "close") s.end();
        else if (reply === "silent") {
        } else if (typeof reply === "string") s.write(reply);
        else if (reply.delay) setTimeout(() => !s.destroyed && s.write(`${JSON.stringify(reply.body)}\n`), reply.delay);
        else if (reply.chunks) {
          s.write(reply.chunks[0]);
          setTimeout(() => !s.destroyed && s.write(reply.chunks[1]), 30);
        } else s.write(`${JSON.stringify(reply)}\n`);
      }
    });
  });
  return new Promise((resolve) =>
    server.listen(L.SOCK, () =>
      resolve({
        lines,
        close: () =>
          new Promise((r) => {
            for (const s of sockets) s.destroy();
            server.close(() => {
              fs.rmSync(L.SOCK, { force: true });
              r();
            });
          }),
      }),
    ),
  );
}

// --- Running ----------------------------------------------------------------

function stdinOf(input) {
  if (input === undefined) return { data: "" };
  if (Buffer.isBuffer(input)) return { data: input };
  if (typeof input === "string") return { data: input };
  if (input.hold !== undefined) return { data: input.text, hold: input.hold };
  return { data: JSON.stringify(input) };
}

function envFor(c) {
  const env = { ...BASE_ENV };
  if (c.gmaxHome === "primary") env.GMAX_HOME = L.GDIR;
  else if (c.gmaxHome === "elsewhere") env.GMAX_HOME = L.ALT;
  for (const [k, v] of Object.entries(c.env ?? {})) {
    if (v === undefined) delete env[k];
    else env[k] = v;
  }
  return env;
}

function exec(which, c) {
  return new Promise((resolve) => {
    const command = which === "node" ? process.execPath : RUST;
    const argv = which === "node" ? [path.join(HOOKS, `${c.hook}.js`)] : ["hook", c.hook];
    const devnull = c.input?.devnull === true;
    const child = spawn(command, argv, { cwd: c.cwd, env: envFor(c), stdio: [devnull ? "ignore" : "pipe", "pipe", "pipe"] });
    const out = [];
    const err = [];
    child.stdout.on("data", (d) => out.push(d));
    child.stderr.on("data", (d) => err.push(d));
    const timer = setTimeout(() => child.kill("SIGKILL"), 20_000);
    child.on("close", (code, signal) => {
      clearTimeout(timer);
      resolve({ stdout: Buffer.concat(out).toString("utf8"), stderr: Buffer.concat(err).toString("utf8"), code, signal });
    });
    if (!devnull) {
      child.stdin.on("error", () => {});
      const { data, hold } = stdinOf(c.input);
      child.stdin.write(data);
      if (hold) setTimeout(() => child.stdin.end(), hold);
      else child.stdin.end();
    }
  });
}

async function prepare(c) {
  reset(c);
  let daemon = null;
  if (c.daemon === "stale") fs.writeFileSync(L.SOCK, "");
  else if (c.daemon !== "absent") daemon = await serve(c.daemon);
  c.after?.(ctx);
  const now = Date.now();
  for (const d of [L.HOME, L.TMP]) ageFiles(d, now);
  return daemon;
}

async function runCase(which, c) {
  const daemon = await prepare(c);
  const t0 = Date.now();
  const r = await exec(which, c);
  const t1 = Date.now();
  // A detached daemon start records itself shortly after the hook exits.
  if (!daemon) await sleep(250);
  const files = snapshot(t0, t1);
  const lines = daemon ? daemon.lines.slice() : [];
  if (daemon) await daemon.close();
  return { ...r, files, lines: c.linesAsSet ? [...new Set(lines)].sort() : lines.sort(), ms: t1 - t0 };
}

// Node leaves these errors uncaught and prints a stack no port reproduces:
// the error line is compared in place of the whole stderr.
function errorLine(stderr) {
  return stderr.split("\n").find((l) => /^\w*Error\b/.test(l)) ?? `<no error line> ${stderr}`;
}

function compare(c, n, r) {
  const diffs = [];
  const fields = [
    ["stdout", n.stdout, r.stdout],
    c.crash ? ["error line", errorLine(n.stderr), r.stderr.replace(/\n$/, "")] : ["stderr", n.stderr, r.stderr],
    ["exit", `${n.code}/${n.signal}`, `${r.code}/${r.signal}`],
    ["files", n.files.join("\n"), r.files.join("\n")],
    ["daemon lines", n.lines.join("\n"), r.lines.join("\n")],
  ];
  for (const [name, a, b] of fields) if (a !== b) diffs.push({ name, node: a, rust: b });
  return diffs;
}

const only = typeof args.only === "string" ? args.only : null;
const selected = CASES(ctx).filter((c) => !only || c.name.includes(only));
const report = [];
const log = fs.createWriteStream(path.join(OUT, "diffs.txt"));

async function canary() {
  const c = CASES(ctx).find((x) => x.name === "canary: activity, daemon absent, starts the shim");
  const n = await runCase("node", c);
  if (!n.files.some((f) => f.startsWith("rec/spawn f argv=watch --daemon -b"))) {
    console.error("canary failed: Node's daemon start did not reach the shim; refusing to continue");
    console.error(n.files.join("\n"));
    process.exit(3);
  }
}

async function main() {
  await canary();
  let equal = 0;
  let crashEqual = 0;
  const crashes = selected.filter((c) => c.crash).length;
  for (const c of selected) {
    const n = await runCase("node", c);
    if (args["node-only"]) {
      report.push({ name: c.name, node: n });
      continue;
    }
    const r = await runCase("rust", c);
    const diffs = compare(c, n, r);
    report.push({ name: c.name, hook: c.hook, node: n, rust: r, diffs });
    if (diffs.length === 0) {
      if (c.crash) crashEqual++;
      else equal++;
    } else {
      console.log(`DIFF ${c.name}: ${diffs.map((d) => d.name).join(", ")}`);
      log.write(`=== ${c.name} (${c.hook})\n`);
      for (const d of diffs) {
        const a = d.node.split("\n");
        const b = d.rust.split("\n");
        const onlyA = a.filter((x) => !b.includes(x)).map((x) => `- ${x.slice(0, 300)}`);
        const onlyB = b.filter((x) => !a.includes(x)).map((x) => `+ ${x.slice(0, 300)}`);
        log.write(`--- ${d.name}\n${[...onlyA, ...onlyB].join("\n")}\n`);
      }
    }
  }
  let chainsOk = 0;
  const chains = only || args["node-only"] ? [] : CHAINS(ctx);
  for (const ch of chains) {
    const ok = await runChain(ch);
    if (ok) chainsOk++;
  }
  fs.writeFileSync(path.join(OUT, "report.json"), JSON.stringify(report, null, 1));
  if (args["node-only"]) {
    console.log(`recorded ${report.length} Node runs in ${path.join(OUT, "report.json")}`);
  } else {
    const plain = selected.length - crashes;
    console.log(`cases: ${selected.length}; byte-equal: ${equal}/${plain}; uncaught-error cases equal (stdout, exit, error line, files, daemon lines): ${crashEqual}/${crashes}; cross-implementation chains: ${chainsOk}/${chains.length}`);
  }
  if (args.timing) await timing(Number(args.timing));
  log.end();
}

// A lease one implementation recorded is honored by the other: the second
// activity hook finds the first one's state and sends nothing.
async function runChain(ch) {
  const daemon = await prepare(ch.case);
  await exec(ch.first, ch.case);
  const before = daemon.lines.length;
  await sleep(50);
  const t0 = Date.now();
  await exec(ch.second, ch.case);
  const sent = daemon.lines.slice(before);
  const files = snapshot(t0, Date.now());
  await daemon.close();
  const ok = sent.length === 0 && files.some((f) => f.includes("hook-watch-leases/") && f.includes(" old "));
  console.log(`chain ${ch.first} then ${ch.second}: ${ok ? "ok" : "FAILED"} (second sent ${sent.length} lines)`);
  if (!ok) log.write(`=== chain ${ch.first} then ${ch.second}\n${sent.join("\n")}\n${files.join("\n")}\n`);
  return ok;
}

async function timing(runs) {
  const median = (xs) => {
    const s = [...xs].sort((a, b) => a - b);
    return s.length % 2 ? s[(s.length - 1) / 2] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2;
  };
  const all = CASES(ctx);
  console.log(`\nwarm hook time, median of ${runs} runs (ms, spawn to exit):`);
  console.log("hook            node    rust   case");
  for (const [hook, name] of TIMING) {
    const c = all.find((x) => x.name === name);
    const times = { node: [], rust: [] };
    for (const which of ["node", "rust"]) {
      for (let i = 0; i <= runs; i++) {
        const daemon = await prepare(c);
        const t0 = process.hrtime.bigint();
        await exec(which, c);
        const ms = Number(process.hrtime.bigint() - t0) / 1e6;
        if (daemon) await daemon.close();
        if (i > 0) times[which].push(ms);
      }
    }
    console.log(`${hook.padEnd(15)} ${median(times.node).toFixed(1).padStart(6)}  ${median(times.rust).toFixed(1).padStart(6)}   ${name}`);
  }
}

await main();
