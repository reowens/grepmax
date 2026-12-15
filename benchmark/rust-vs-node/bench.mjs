#!/usr/bin/env node
// Node against Rust: daemon and client measurements on one machine.
//
//   node benchmark/rust-vs-node/bench.mjs run  --side node|rust --id <id> --work <scratch> --rust <gmaxd> [--only express] [--gate-cap <s>]
//   node benchmark/rust-vs-node/bench.mjs idle --ids n1,r1,... --work <scratch> --rust <gmaxd> [--minutes 30]
//
// `run` builds a fresh home, starts the daemon the way the user unit does
// (`gmax watch --daemon`; on the Rust side config.json's `gmaxd` key makes
// it exec `gmaxd serve`), indexes the gmax repo, express and lodash, runs the
// 116 eval queries twice, edits 100 files and waits until each is searchable,
// restarts the daemon, times the clients, and stops it. Every block appends
// 1 JSON line to data/<block>.jsonl with the load average and the top 3 other
// CPU users. `<scratch>` must hold shared/models, shared/grammars and
// c/<id>/{express,lodash}; nothing is written outside it except data/.
import * as fs from "node:fs";
import * as path from "node:path";
import { spawn } from "node:child_process";
import {
  REPO, HERE, NODE_ENTRY, append, context, distHash, home, hwm, ipc, loadGate, nodeCallCount, now,
  parseArgs, run, sampler, setupHome, sha, sleep, startDaemon, stats, stopDaemon, treeFingerprint, treeUsage,
} from "./lib.mjs";

const args = parseArgs(process.argv.slice(2));
const WORK = path.resolve(args.work ?? "");
const RUST = path.resolve(args.rust ?? "");
if (!args.work || !fs.existsSync(RUST)) {
  console.error("usage: bench.mjs run|idle --work <scratch> --rust <gmaxd> ...");
  process.exit(2);
}
const QUERIES = JSON.parse(fs.readFileSync(path.join(HERE, "queries.json"), "utf8"));
const GATE_CAP = Number(args["gate-cap"] ?? 600) * 1000;
const log = (...m) => console.log(new Date().toISOString().slice(11, 19), ...m);

function meta(h) {
  return { side: h.side, id: h.id, tree: treeFingerprint(), dist: distHash(), gmaxd: sha(RUST) };
}

async function index(h, d, names) {
  const s = sampler(d.pid);
  const t0 = now();
  const per = {};
  for (const name of names) {
    const t = now();
    let progress = 0;
    const r = await ipc(h.sock, { cmd: "add", root: h.roots[name] }, { timeoutMs: 20 * 60_000, onLine: () => progress++ });
    per[name] = { ms: now() - t, ok: r?.ok === true, indexed: r?.indexed ?? null, error: r?.ok ? undefined : r?.error };
    log(h.id, "indexed", name, Math.round(per[name].ms), "ms", r?.ok ? "" : JSON.stringify(r));
  }
  const wallMs = now() - t0;
  const u = s.stop();
  // Rows per project as the daemon reports them (`gmax project`'s verb), read after the timed part.
  const chunks = {}, chunkErrors = {};
  for (const n of new Set([...names, ...(args.rest ? String(args.rest).split(",") : [])])) {
    let r;
    for (let i = 0; i < 3; i++) {
      r = await ipc(h.sock, { cmd: "rows.project", projectRoot: h.roots[n] }, { timeoutMs: 120_000 });
      if (r?.ok) break;
      await sleep(10_000);
    }
    chunks[n] = r?.overview?.chunks ?? null;
    if (!r?.ok) chunkErrors[n] = r?.error ?? "no answer";
  }
  return { wallMs, ...u, per, chunks, ...(Object.keys(chunkErrors).length ? { chunkErrors } : {}), totalChunks: names.reduce((a, n) => a + (chunks[n] ?? 0), 0), chunksAll: Object.values(chunks).reduce((a, b) => a + (b ?? 0), 0) };
}

async function searchPass(h, names) {
  const rows = [];
  for (const name of names) {
    for (const q of QUERIES[name]) {
      const root = h.roots[name];
      const t = now();
      const r = await ipc(h.sock, { cmd: "search", projectRoot: root, query: q, limit: 10, pathPrefix: `${root}/`, rerank: false });
      rows.push({ set: name, ms: now() - t, ok: r?.ok === true, n: Array.isArray(r?.data) ? r.data.length : 0 });
    }
  }
  return rows;
}

const IGNORED_DIRS = new Set(["node_modules", "dist", "build", "out", "target", "coverage", "vendor", "fixtures", "benchmark", "testdata", "__fixtures__", "__snapshots__"]);

function pickFiles(h, names) {
  const pool = [];
  for (const name of names.filter((n) => n !== "gmax")) {
    const root = h.roots[name];
    const walk = (dir) => {
      for (const e of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
        // Skip what gmax never indexes (DEFAULT_IGNORE_PATTERNS): an edit there is never searchable.
        if (e.name.startsWith(".") || IGNORED_DIRS.has(e.name) || e.name.endsWith(".min.js")) continue;
        const p = path.join(dir, e.name);
        if (e.isDirectory()) walk(p);
        else if (e.name.endsWith(".js") && fs.statSync(p).size < 200_000) pool.push({ name, root, file: p });
      }
    };
    walk(root);
  }
  if (pool.length < 100) throw new Error(`edit pool has ${pool.length} files, needs 100`);
  // Spread the 100 across the pool so both corpora and many folders are edited.
  const step = pool.length / 100;
  return Array.from({ length: 100 }, (_, i) => pool[Math.floor(i * step)]);
}

const chunkPath = (c) => c.path ?? c.metadata?.path ?? c.file ?? c.filePath;
const chunkText = (c) => [c.content, c.text, c.snippet, c.body, c.code].filter((x) => typeof x === "string").join("\n");

async function editUntilSearchable(h, names, capMs = 10 * 60_000) {
  const files = pickFiles(h, names);
  const tag = `bench${Date.now().toString(36)}`;
  const t0 = now();
  files.forEach((f, i) => {
    f.token = `${tag}x${i}`;
    fs.appendFileSync(f.file, `\nfunction ${f.token}() {\n  return "${f.token}";\n}\n`);
  });
  const writeMs = now() - t0;
  const pending = new Set(files);
  const seen = [];
  let polls = 0;
  while (pending.size && now() - t0 < capMs) {
    polls++;
    const batch = [...pending];
    for (let i = 0; i < batch.length; i += 10) {
      await Promise.all(batch.slice(i, i + 10).map(async (f) => {
        // The daemon reads pathPrefix as a folder, so scope to the file's folder.
        const r = await ipc(h.sock, { cmd: "search", projectRoot: f.root, query: f.token, limit: 20, pathPrefix: path.dirname(f.file), rerank: false }, { timeoutMs: 30_000 });
        if (r?.ok && Array.isArray(r.data) && r.data.some((c) => chunkPath(c) === f.file && chunkText(c).includes(f.token))) {
          pending.delete(f);
          seen.push(now() - t0);
        }
      }));
    }
    if (pending.size) await sleep(250);
  }
  seen.sort((a, b) => a - b);
  return { files: files.length, writeMs, allMs: pending.size ? null : seen.at(-1), firstMs: seen[0] ?? null, p50Ms: seen[49] ?? null, missing: pending.size, polls };
}

// MCP tool calls against the gmax repo; the express set when only it is indexed (smoke runs).
const MCP_CASES = {
  gmax: [["semantic_search", { query: "How do we merge vector and keyword results before rerank?" }], ["trace_calls", { symbol: "createMarker" }], ["code_skeleton", { target: "src/lib/utils/project-marker.ts" }]],
  express: [["semantic_search", { query: "createApplication" }], ["trace_calls", { symbol: "createApplication" }], ["code_skeleton", { target: "lib/express.js" }]],
};

async function mcpSession(h, side, proj) {
  const [cmd, argv] = side === "rust" ? [path.join(h.bin, "gmax"), ["mcp"]] : [process.execPath, [NODE_ENTRY, "mcp"]];
  const t0 = now();
  const child = spawn(cmd, argv, { cwd: h.roots[proj], env: h.env, stdio: ["pipe", "pipe", "ignore"] });
  let buf = "";
  const waiting = new Map();
  child.stdout.on("data", (d) => {
    buf += d;
    let nl;
    while ((nl = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, nl);
      buf = buf.slice(nl + 1);
      try { const m = JSON.parse(line); waiting.get(m.id)?.(m); } catch {}
    }
  });
  let id = 0;
  const call = (method, params, ms = 120_000) => new Promise((res) => {
    const my = ++id;
    const t = setTimeout(() => res({ error: "bench timeout" }), ms);
    waiting.set(my, (m) => { clearTimeout(t); res(m); });
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id: my, method, params })}\n`);
  });
  const init = await call("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "bench", version: "0" } }, 60_000);
  const initMs = now() - t0;
  const initRss = treeUsage(child.pid)?.rss ?? NaN;
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
  const tools = {};
  const calls = MCP_CASES[proj];
  for (const [name, a] of calls) {
    const t = now();
    const r = await call("tools/call", { name, arguments: a });
    const text = (r.result?.content ?? []).map((c) => c.text ?? "").join("\n");
    tools[name] = { ms: now() - t, ok: !!r.result && !r.result.isError, chars: text.length };
  }
  const end = hwm(child.pid);
  const endTree = treeUsage(child.pid);
  child.stdin.end();
  const exited = await Promise.race([new Promise((r) => child.once("exit", r)).then(() => true), sleep(5000).then(() => false)]);
  if (!exited) child.kill("SIGTERM");
  return { initMs, initOk: !!init.result, initRssMB: initRss / 2 ** 20, endRssMB: (endTree?.rss ?? end.rss) / 2 ** 20, hwmMB: end.hwm / 2 ** 20, tools };
}

async function clients(h, d, proj) {
  const side = h.side;
  const gmaxCmd = side === "rust" ? [path.join(h.bin, "gmax"), []] : [process.execPath, [NODE_ENTRY]];
  const calls0 = nodeCallCount(h);
  const version = [];
  for (let i = 0; i < 6; i++) {
    const r = run(gmaxCmd[0], [...gmaxCmd[1], "--version"], { env: h.env, cwd: h.roots[proj] });
    if (i > 0) version.push({ ms: r.ms, ok: r.code === 0 && r.stdout.trim().length > 0 });
  }
  const search = [];
  const qs = QUERIES[proj].slice(0, 5);
  for (const [i, q] of [qs[0], ...qs].entries()) {
    const cwd = h.roots[proj];
    const r = run(gmaxCmd[0], [...gmaxCmd[1], "search", q, "--agent"], { env: h.env, cwd });
    if (i > 0) search.push({ ms: r.ms, ok: r.code === 0 && r.stdout.trim().length > 0, lines: r.stdout.split("\n").filter(Boolean).length });
  }
  const mcp = [];
  for (let i = 0; i < 3; i++) mcp.push(await mcpSession(h, side, proj));
  const handedOff = nodeCallCount(h) - calls0;
  return { version, search, mcp, handedOffToNode: handedOff, ctx: await context([d.pid]) };
}

async function runOne() {
  const side = args.side;
  const h = home(WORK, side, args.id, RUST);
  // --only: the projects this command indexes; --rest: the projects the
  // search, edit, restart and client blocks use (default: --only). A project
  // set too large for 1 command is indexed as `--only a --index-only`, then
  // `--reuse --only b,c --rest a,b,c` in the same home; the rows add up.
  const names = args.only ? String(args.only).split(",") : ["gmax", "express", "lodash"];
  if (!args.reuse) setupHome(h, WORK);
  // --from-snap: start from a store copied after a gmax-repo-only index, so
  // later runs index express and lodash fresh beside an identical gmax index.
  if (args["from-snap"]) {
    for (const e of fs.readdirSync(args["from-snap"])) {
      if (["config.json", "daemon.sock", "daemon.pid", "daemon.lock", "logs"].includes(e)) continue;
      fs.cpSync(path.join(args["from-snap"], e), path.join(h.GMAX_HOME, e), { recursive: true });
    }
  }
  const m = meta(h);
  // 1 wait budget per run (--gate-cap, default 600 s) shared by the gates
  // before each block, at most 180 s per later block. A run whose first gate
  // fails does not start; chart.mjs counts only blocks whose own gate passed.
  log(h.id, side, "gate");
  const gate = await loadGate(GATE_CAP);
  log(h.id, "load", gate.load1, "waited", gate.gateWaitS, "s");
  if (!gate.gatePassed) {
    log(h.id, "gate failed; top", JSON.stringify(gate.top));
    process.exit(3);
  }
  let budgetMs = GATE_CAP - gate.gateWaitS * 1000;
  const subGate = async (pids) => {
    const g = await loadGate(Math.max(0, Math.min(budgetMs, 180_000)), pids);
    budgetMs -= g.gateWaitS * 1000;
    if (!g.gatePassed) log(h.id, "gate not passed, load", g.load1, "top", JSON.stringify(g.top));
    return g;
  };
  const d = await startDaemon(h);
  log(h.id, "cold start", Math.round(d.readyMs), "ms", d.exe);
  const idx = await index(h, d, names);
  append("index.jsonl", { ...m, names, gate, coldStartMs: d.readyMs, ...idx, ctx: await context([d.pid]) });
  log(h.id, "index", Math.round(idx.wallMs), "ms cpu", idx.cpuS.toFixed(1), "peak", idx.peakRssMB.toFixed(0), "MB chunks", idx.totalChunks);
  if (args["index-only"]) {
    await stopDaemon(d);
    append("runs.jsonl", { ...m, part: names, done: new Date().toISOString(), treeAfter: treeFingerprint() });
    return;
  }
  const all = args.rest ? String(args.rest).split(",") : names;

  const g2 = await subGate([d.pid]);
  const p1 = await searchPass(h, all);
  const p2 = await searchPass(h, all);
  const sum = (rows) => ({ ...stats(rows.map((r) => r.ms)), failed: rows.filter((r) => !r.ok).length, empty: rows.filter((r) => r.n === 0).length });
  append("search.jsonl", { ...m, gate: g2, queries: p2.length, pass1: sum(p1), pass2: sum(p2), ms1: p1.map((r) => Math.round(r.ms * 10) / 10), ms2: p2.map((r) => Math.round(r.ms * 10) / 10), ctx: await context([d.pid]) });
  log(h.id, "search p50/p95", sum(p2).median?.toFixed(1), sum(p2).p95?.toFixed(1), "failed", sum(p2).failed);

  const g3 = await subGate([d.pid]);
  const es = sampler(d.pid);
  const edit = await editUntilSearchable(h, all);
  append("edit.jsonl", { ...m, gate: g3, ...edit, ...es.stop(), ctx: await context([d.pid]) });
  log(h.id, "edit all searchable", edit.allMs && Math.round(edit.allMs), "ms missing", edit.missing);

  const g4 = await subGate([d.pid]);
  const stopMs = await stopDaemon(d);
  const d2 = await startDaemon(h);
  const t = now();
  const first = await ipc(h.sock, { cmd: "search", projectRoot: h.roots[all[0]], query: QUERIES[all[0]][0], limit: 10, pathPrefix: `${h.roots[all[0]]}/`, rerank: false });
  append("restart.jsonl", { ...m, gate: g4, stopMs, readyMs: d2.readyMs, firstSearchMs: now() - t, firstSearchOk: first?.ok === true, rssAfterReadyMB: (treeUsage(d2.pid)?.rss ?? NaN) / 2 ** 20, ctx: await context([d2.pid]) });
  log(h.id, "restart stop", Math.round(stopMs), "ready", Math.round(d2.readyMs));

  if (!args["no-clients"] && (all.includes("gmax") || all.includes("express"))) {
    const g5 = await subGate([d2.pid]);
    const c = await clients(h, d2, all.includes("gmax") ? "gmax" : "express");
    append("clients.jsonl", { ...m, gate: g5, ...c });
    log(h.id, "clients version", stats(c.version.map((x) => x.ms)).median.toFixed(1), "search", stats(c.search.map((x) => x.ms)).median.toFixed(1), "mcp init", stats(c.mcp.map((x) => x.initMs)).median.toFixed(1), "handed off", c.handedOffToNode);
  }
  await stopDaemon(d2);
  append("runs.jsonl", { ...m, done: new Date().toISOString(), treeAfter: treeFingerprint() });
}

async function idle() {
  const ids = String(args.ids).split(",");
  const minutes = Number(args.minutes ?? 30);
  const homes = ids.map((id) => home(WORK, id.startsWith("r") ? "rust" : "node", id, RUST));
  const gate = await loadGate(GATE_CAP);
  if (!gate.gatePassed) {
    log("idle gate failed, load", gate.load1, "top", JSON.stringify(gate.top));
    process.exit(3);
  }
  const ds = [];
  for (const h of homes) {
    const d = await startDaemon(h);
    for (const root of Object.values(h.roots)) await ipc(h.sock, { cmd: "watch", root, holder: "bench-idle", ttlMs: 3 * 3600_000 });
    ds.push({ h, d });
    log(h.id, "up", d.exe, Math.round(d.readyMs), "ms");
  }
  append("idle.jsonl", { kind: "start", ids, gate, tree: treeFingerprint(), dist: distHash(), gmaxd: sha(RUST), settleS: 60, minutes });
  await sleep(60_000);
  const base = new Map(ds.map(({ h, d }) => [h.id, treeUsage(d.pid)]));
  const t0 = Date.now();
  let tick = 0;
  while (Date.now() - t0 < minutes * 60_000) {
    await sleep(10_000);
    tick++;
    const rows = ds.map(({ h, d }) => {
      const u = treeUsage(d.pid);
      return { id: h.id, side: h.side, cpuS: u ? u.cpu - base.get(h.id).cpu : null, rssMB: u ? u.rss / 2 ** 20 : null, procs: u?.procs ?? 0 };
    });
    const rec = { kind: "sample", t: Math.round((Date.now() - t0) / 1000), rows };
    if (tick % 6 === 0) Object.assign(rec, await context(ds.map(({ d }) => d.pid)));
    append("idle.jsonl", rec);
  }
  for (const { h, d } of ds) await stopDaemon(d);
  append("idle.jsonl", { kind: "end", tree: treeFingerprint() });
}

if (args._[0] === "run") await runOne();
else if (args._[0] === "idle") await idle();
else { console.error("usage: bench.mjs run|idle ..."); process.exit(2); }
process.exit(0);
