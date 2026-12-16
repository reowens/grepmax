#!/usr/bin/env node
// Node against Rust: daemon and client measurements on one machine.
//
//   node benchmark/rust-vs-node/bench.mjs run  --side node|rust --id <id> --work <scratch> --rust <gmaxd> [--only express] [--gate-cap <s>]
//   node benchmark/rust-vs-node/bench.mjs starts --pairs 8 [--ids n1,r1] --work <scratch> --rust <gmaxd>
//   node benchmark/rust-vs-node/bench.mjs idle --ids n1,r1 --work <scratch> --rust <gmaxd> [--minutes 30] [--warm-minutes 1]
//
// `run` builds a fresh home, starts the daemon the way the user unit does
// (`gmax watch --daemon` using each implementation directly), indexes the gmax repo, express and lodash, runs the
// 116 eval queries twice, times a 100-file burst and a separate single edit,
// restarts after watches settle, times the clients, and stops it. Every block appends
// 1 JSON line to BENCH_DATA/<block>.jsonl with the load average and the top 3 other
// CPU users. `<scratch>` must hold shared/models, shared/grammars and
// c/<id>/{gmax,express,lodash}; nothing is written outside it except data/.
import * as fs from "node:fs";
import * as path from "node:path";
import { spawn } from "node:child_process";
import { inputs } from "../../crates/gmaxd/check/cli/inputs.mjs";
import {
  DATA, HERE, allProcs, stopAll, append, context, home, hwm, ipc, load1, loadGate, nodeCallCount, now,
  parseArgs, run, sampler, setupHome, setupNodeCleanup, sleep, startDaemon, stats, stopDaemon, treeFingerprint, treeUsage,
} from "./lib.mjs";

const args = parseArgs(process.argv.slice(2));
const WORK = path.resolve(args.work ?? "");
const RUST = path.resolve(args.rust ?? "");
if (DATA === path.join(HERE, "data")) throw new Error("Set BENCH_DATA to a fresh comparison directory");
if (!args.work || !args.rust || !fs.statSync(WORK).isDirectory() || !fs.statSync(RUST).isFile()) {
  console.error("usage: bench.mjs run|idle|starts|paired-search --work <scratch> --rust <gmaxd> ...");
  process.exit(2);
}
const { reference, candidate } = inputs({
  reference: process.env.GMAX_TS_REFERENCE, rust: RUST,
  payload: path.dirname(path.dirname(fs.realpathSync(RUST))),
}, { HOME: WORK, GMAX_HOME: path.join(WORK, "identity"), PATH: "/usr/bin:/bin" }, WORK, false);
const QUERIES = JSON.parse(fs.readFileSync(path.join(HERE, "queries.json"), "utf8"));
const GATE_CAP = Number(args["gate-cap"] ?? 600) * 1000;
const log = (...m) => console.log(new Date().toISOString().slice(11, 19), ...m);
const epoch = (t) => performance.timeOrigin + t;

function benchmarkLog(h, startByte, endByte) {
  if (h.side !== "rust" || endByte <= startByte) return undefined;
  const fd = fs.openSync(h.log, "r");
  try {
    const data = Buffer.alloc(endByte - startByte);
    const bytes = fs.readSync(fd, data, 0, data.length, startByte);
    return data.toString("utf8", 0, bytes).split("\n").filter(line => /\] bench /.test(line));
  } finally {
    fs.closeSync(fd);
  }
}

function meta(h) {
  return { side: h.side, id: h.id, tree: treeFingerprint(), dist: reference.distSha256,
    node: reference.node, pin: reference.commit, gmaxd: candidate.binarySha256, source: candidate.sourceSha256,
    launcher: h.side === "node" ? "node dist/bin.js" : "native gmax" };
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

async function search(h, name, query) {
  const root = h.roots[name];
  const t = now();
  const r = await ipc(h.sock, { cmd: "search", projectRoot: root, query, limit: 10, pathPrefix: root + "/", rerank: false });
  return { set: name, ms: now() - t, ok: r?.ok === true, n: Array.isArray(r?.data) ? r.data.length : 0 };
}

async function searchPass(homes, names, start = 0) {
  const rows = homes.map(() => []);
  let order = start;
  for (const name of names) {
    for (const q of QUERIES[name]) {
      for (let i = 0; i < homes.length; i++) {
        const side = (order + i) % homes.length;
        rows[side].push(await search(homes[side], name, q));
      }
      order++;
    }
  }
  return rows;
}

function recordSearch(file, m, gate, p1, p2, ctx) {
  const sum = rows => ({ ...stats(rows.map(r => r.ms)), failed: rows.filter(r => !r.ok).length, empty: rows.filter(r => r.n === 0).length });
  const times = rows => rows.map(r => Math.round(r.ms * 10) / 10);
  const pass1 = sum(p1), pass2 = sum(p2);
  append(file, { ...m, gate, queries: p2.length, pass1, pass2, ms1: times(p1), ms2: times(p2), ctx });
  log(m.id, "search p50/p95", pass2.median?.toFixed(1), pass2.p95?.toFixed(1), "failed", pass2.failed);
}

// A separate, balanced query block for when an initial load gate failed.
// Keep both original observations. Never mix post-edit and fresh indexes.
async function pairedSearch() {
  const ids = String(args.ids).split(",");
  if (ids.length !== 2 || ids[0] === ids[1]) throw new Error("Expected --ids nodeId,rustId");
  const homes = ["node", "rust"].map((side, i) => home(WORK, side, ids[i], RUST));
  const pairId = `${Date.now()}-${process.pid}`;
  const editFile = path.join(DATA, "edit.jsonl");
  const edits = fs.existsSync(editFile) ? fs.readFileSync(editFile, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [];
  const selected = homes.map(h => edits.filter(r => r.id === h.id && r.side === h.side));
  if (selected.some(rows => rows.some(r => r.phase !== undefined))) {
    for (const phase of ["burst", "single"]) {
      const matched = selected.map(rows => rows.findLast(r => r.phase === phase));
      if (matched.some(r => r?.missing !== 0 || !Array.isArray(r.coverage) || r.pin !== reference.commit || r.gmaxd !== candidate.binarySha256) ||
          JSON.stringify(matched[0].coverage.map(f => [f.path, f.token])) !== JSON.stringify(matched[1].coverage.map(f => [f.path, f.token])))
        throw new Error(`Paired search requires matching completed ${phase} edits for the selected homes. See edit.jsonl`);
    }
  }
  const gate = await loadGate(GATE_CAP);
  if (!gate.gatePassed) {
    for (const h of homes) append("paired-search.jsonl", { ...meta(h), pairId, gate });
    throw new Error("Paired search exceeded load limit");
  }
  const pids = [];
  for (const h of homes) pids.push((await startDaemon(h)).pid);
  const names = Object.keys(QUERIES);
  const first = await searchPass(homes, names);
  const second = await searchPass(homes, names, 1);
  const ctx = await context(pids);
  homes.forEach((h, i) => recordSearch("paired-search.jsonl", { ...meta(h), pairId }, gate, first[i], second[i], ctx));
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
        else if (e.isFile() && e.name.endsWith(".js") && fs.statSync(p).size < 200_000) pool.push({ name, root, file: p });
      }
    };
    walk(root);
  }
  if (pool.length < 100) throw new Error(`edit pool has ${pool.length} files, needs 100`);
  // Spread the 100 across the pool so both corpora and many folders are edited.
  const step = pool.length / 100;
  const burst = Array.from({ length: 100 }, (_, i) => pool[Math.floor(i * step)]);
  const selected = new Set(burst);
  const single = pool.find(f => !selected.has(f)) ?? burst[0];
  return { burst, single };
}

const chunkPath = (c) => c.path ?? c.metadata?.path ?? c.file ?? c.filePath;
const chunkText = (c) => [c.content, c.text, c.snippet, c.body, c.code].filter((x) => typeof x === "string").join("\n");

async function editUntilSearchable(h, d, files, phase, capMs = 10 * 60_000) {
  const edits = files.map((f, i) => {
    const token = phase === "burst" ? `gmaxbenchmarkerx${i}` : "gmaxbenchmarkersingle";
    if (fs.readFileSync(f.file, "utf8").includes(`function ${token}()`))
      throw new Error(`Edit marker is already present in ${f.file}. Use fresh corpus copies.`);
    return { ...f, token, path: path.relative(h.corpus, f.file), attempts: 0, errors: 0 };
  });
  const logStartByte = fs.statSync(h.log).size;
  const usage = sampler(d.pid);
  const t0 = now();
  const pending = new Set(edits);
  const seen = [];
  let polls = 0, writeMs, elapsedMs, resources;
  try {
    for (const f of edits) {
      f.writeStartMs = now() - t0;
      fs.appendFileSync(f.file, `\nfunction ${f.token}() {\n  return "${f.token}";\n}\n`);
      f.writeDoneMs = now() - t0;
    }
    writeMs = now() - t0;
    while (pending.size && now() - t0 < capMs) {
      polls++;
      const batch = [...pending];
      for (let i = 0; i < batch.length && now() - t0 < capMs; i += 10) {
        await Promise.all(batch.slice(i, i + 10).map(async (f) => {
          const probeStartMs = now() - t0;
          f.attempts++;
          // The daemon reads pathPrefix as a folder, so scope to the file's folder.
          const r = await ipc(h.sock, { cmd: "search", projectRoot: f.root, query: f.token, limit: 20, pathPrefix: path.dirname(f.file), rerank: false },
            { timeoutMs: Math.min(30_000, Math.max(1, capMs - probeStartMs)) });
          const observedMs = now() - t0;
          if (!r?.ok || !Array.isArray(r.data)) f.errors++;
          else if (!r.data.some((c) => chunkPath(c) === f.file && chunkText(c).includes(f.token))) f.lastMissMs = observedMs;
          else if (observedMs <= capMs) {
            pending.delete(f);
            seen.push(observedMs);
            Object.assign(f, { probeStartMs, observedMs, probeMs: observedMs - probeStartMs });
          }
        }));
      }
      const remaining = capMs - (now() - t0);
      if (pending.size && remaining > 0) await sleep(Math.min(250, remaining));
    }
  } finally {
    elapsedMs = now() - t0;
    resources = usage.stop();
  }
  seen.sort((a, b) => a - b);
  const coverage = edits.map(({ root, file, name, ...f }) => f);
  return { phase, pid: d.pid, atMs: epoch(t0), elapsedMs, logStartByte, logEndByte: fs.statSync(h.log).size, ...resources,
    files: edits.length, writeMs, allMs: pending.size ? null : seen.at(-1), firstMs: seen[0] ?? null,
    p50Ms: seen[Math.ceil(edits.length / 2) - 1] ?? null, missing: pending.size, polls, coverage };
}

// MCP tool calls against the gmax repo; the express set when only it is indexed (smoke runs).
const MCP_CASES = {
  gmax: [["semantic_search", { query: "How do we merge vector and keyword results before rerank?" }], ["trace_calls", { symbol: "createMarker" }], ["code_skeleton", { target: "src/lib/utils/project-marker.ts" }]],
  express: [["semantic_search", { query: "createApplication" }], ["trace_calls", { symbol: "createApplication" }], ["code_skeleton", { target: "lib/express.js" }]],
};

async function mcpSession(h, proj) {
  const [cmd, base] = h.command;
  const argv = [...base, "mcp"];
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
  const gmaxCmd = h.command;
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
  for (let i = 0; i < 3; i++) mcp.push(await mcpSession(h, proj));
  const handedOff = nodeCallCount(h) - calls0;
  return { version, search, mcp, handedOffToNode: handedOff, ctx: await context([d.pid]) };
}

async function firstSearch(h, name) {
  const root = h.roots[name];
  const t = now();
  const r = await ipc(h.sock, { cmd: "search", projectRoot: root, query: QUERIES[name][0], limit: 10,
    pathPrefix: root + "/", rerank: false });
  const firstSearchMs = now() - t;
  const hits = r?.data?.length ?? 0;
  return { queryAtMs: epoch(t), firstSearchMs, firstSearchOk: r?.ok === true && hits > 0, hits };
}

function watchesSettled(status, names, h) {
  return status?.ok === true && names.every(name => {
    const project = status.projects?.find(p => p.root === h.roots[name]);
    const state = project?.indexState;
    return project?.status === "watching" && state?.watcherMode === "native" &&
      state.pendingFiles === 0 && state.indexing === false && state.catchupRunning === false;
  });
}

async function waitForWatches(h, names) {
  const t0 = now();
  let quietSince;
  while (now() - t0 < 30_000) {
    const status = await ipc(h.sock, { cmd: "status" }, { timeoutMs: 2000 });
    if (watchesSettled(status, names, h)) {
      quietSince ??= now();
      if (now() - quietSince >= 1000) return now() - t0;
    } else quietSince = undefined;
    await sleep(250);
  }
  return null;
}

async function measureStop(h, d) {
  const logStartByte = fs.statSync(h.log).size;
  const stopMs = await stopDaemon(d);
  const logEndByte = fs.statSync(h.log).size;
  return { stopMs, stopOk: d.stopOk, stopAtMs: d.stopAt, stopPid: d.pid,
    stopLogStartByte: logStartByte, stopLogEndByte: logEndByte, stopStages: benchmarkLog(h, logStartByte, logEndByte) };
}

// No ids: independent empty stores. With ids: restart both indexed stores,
// timing their first real query as well as the first ready ping.
async function starts() {
  const pairs = Number(args.pairs ?? 8);
  const ids = args.ids && String(args.ids).split(",");
  if (!Number.isSafeInteger(pairs) || pairs < 1 || (ids && (ids.length !== 2 || ids[0] === ids[1])))
    throw new Error("Expected --pairs N [--ids nodeId,rustId]");
  const gate = await loadGate(GATE_CAP);
  if (!gate.gatePassed) throw new Error("Startup block exceeded load limit");
  for (let i = 0; i < pairs; i++) {
    const pair = [];
    for (const j of i % 2 ? [1, 0] : [0, 1]) {
      const side = j ? "rust" : "node";
      const h = home(WORK, side, ids ? ids[j] : side + "-cold-" + i, RUST);
      if (!ids) setupHome(h, WORK);
      const d = await startDaemon(h);
      const query = ids ? await firstSearch(h, "gmax") : {};
      const stop = await measureStop(h, d);
      pair.push({ ...meta(h), pair: i + 1, kind: ids ? "indexed" : "empty", exe: d.exe,
        gate, readyMs: d.readyMs, ...stop, ...query });
      log(h.id, i + 1, d.exe, Math.round(d.readyMs), "ms ready", query.firstSearchMs ?? "");
    }
    for (const row of pair) append("starts.jsonl", row);
    if (pair.some(r => r.firstSearchOk === false || !r.stopOk)) throw new Error(`Startup pair ${i + 1} failed. See starts.jsonl`);
  }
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
  if (args["cleanup-runtime"] || args.uv) setupNodeCleanup(h, args["cleanup-runtime"], args.uv);
  for (const name of names) {
    if (!Object.hasOwn(h.roots, name) || fs.realpathSync(h.roots[name]) !== h.roots[name])
      throw new Error("Use scratch copies under c/<id>");
  }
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
  log(h.id, "start", Math.round(d.readyMs), "ms", d.exe);
  const idx = await index(h, d, names);
  append("index.jsonl", { ...m, names, gate, coldStartMs: args.reuse || args["from-snap"] ? null : d.readyMs, exe: d.exe, ...idx, ctx: await context([d.pid]) });
  log(h.id, "index", Math.round(idx.wallMs), "ms cpu", idx.cpuS.toFixed(1), "peak", idx.peakRssMB.toFixed(0), "MB chunks", idx.totalChunks);
  if (Object.values(idx.per).some(row => !row.ok)) throw new Error("Indexing failed. Inspect index.jsonl.");
  if (args["index-only"]) {
    await stopDaemon(d);
    append("runs.jsonl", { ...m, part: names, done: new Date().toISOString(), treeAfter: treeFingerprint() });
    return;
  }
  const all = args.rest ? String(args.rest).split(",") : names;

  const g2 = await subGate([d.pid]);
  const [p1] = await searchPass([h], all);
  const [p2] = await searchPass([h], all);
  recordSearch("search.jsonl", m, g2, p1, p2, await context([d.pid]));

  const files = pickFiles(h, all);
  const recordEdit = async (selected, phase) => {
    const gate = await subGate([d.pid]);
    const edit = await editUntilSearchable(h, d, selected, phase);
    const watchSettleMs = edit.missing ? null : await waitForWatches(h, all);
    const settledLogEndByte = fs.statSync(h.log).size;
    const editStages = benchmarkLog(h, edit.logStartByte, settledLogEndByte);
    append("edit.jsonl", { ...m, gate, ...edit, watchSettleMs, settledLogEndByte, editStages, ctx: await context([d.pid]) });
    log(h.id, phase, "edit all searchable", edit.allMs && Math.round(edit.allMs), "ms missing", edit.missing);
    if (edit.missing) throw new Error(`${h.id}: ${phase} edit coverage incomplete. See edit.jsonl`);
    if (watchSettleMs === null) throw new Error(`${h.id}: watches did not settle after ${phase} edit`);
  };
  await recordEdit(files.burst, "burst");
  await recordEdit([files.single], "single");

  const restartGate = await subGate([d.pid]);
  const watchSettleMs = await waitForWatches(h, all);
  const stop = await measureStop(h, d);
  const d2 = await startDaemon(h);
  const first = await firstSearch(h, all[0]);
  append("restart.jsonl", { ...m, gate: restartGate, ...stop,
    stopCondition: "settled-watches", watchSettleMs, readyMs: d2.readyMs, ...first,
    rssAfterReadyMB: (treeUsage(d2.pid)?.rss ?? NaN) / 2 ** 20, ctx: await context([d2.pid]) });
  if (!first.firstSearchOk) throw new Error("First search after restart failed");
  log(h.id, "restart stop", Math.round(stop.stopMs), "ready", Math.round(d2.readyMs));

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
  const warmMinutes = Number(args["warm-minutes"] ?? 1);
  if (ids.length !== 2 || ids[0] === ids[1] || ![minutes, warmMinutes].every(m => Number.isFinite(m) && m > 0))
    throw new Error("Expected --ids nodeId,rustId [--minutes N] [--warm-minutes N]");
  const homes = ids.map(id => home(WORK, id.startsWith("r") ? "rust" : "node", id, RUST));
  if (homes[0].side === homes[1].side) throw new Error("Idle requires one Node id and one Rust id (starts with r)");
  const names = Object.keys(QUERIES);
  const gate = await loadGate(GATE_CAP);
  if (!gate.gatePassed) {
    log("idle gate failed, load", gate.load1, "top", JSON.stringify(gate.top));
    process.exit(3);
  }
  const ds = [];
  for (const h of homes) {
    const d = await startDaemon(h);
    for (const root of Object.values(h.roots)) {
      const reply = await ipc(h.sock, { cmd: "watch", root, holder: "bench-idle", ttlMs: 3 * 3600_000 });
      if (!reply.ok) throw new Error(`${h.id}: watch failed: ${reply.error}`);
    }
    ds.push({ h, d });
    log(h.id, "up", d.exe, Math.round(d.readyMs), "ms");
  }
  const settled = await Promise.all(ds.map(({ h }) => waitForWatches(h, names)));
  if (settled.includes(null)) throw new Error("Idle watches did not settle");
  const pids = ds.map(({ d }) => d.pid);
  append("idle.jsonl", { kind: "start", ids, gate, tree: treeFingerprint(), dist: reference.distSha256,
    pin: reference.commit, gmaxd: candidate.binarySha256, source: candidate.sourceSha256, settleS: 60, minutes, warmMinutes });
  await sleep(60_000);
  const samplePhase = async (phase, durationMs) => {
    const t0 = now();
    let baseline;
    for (let delay = 0, tick = 0; ; delay = Math.min(delay + 10_000, durationMs), tick++) {
      const wait = t0 + delay - now();
      if (wait > 0) await sleep(wait);
      const at = now();
      const procs = allProcs();
      const usage = ds.map(({ d }) => treeUsage(d.pid, procs, true));
      if (usage.some(u => !u)) throw new Error(`Lost a daemon during ${phase} idle`);
      baseline ??= usage;
      const rows = ds.map(({ h }, i) => ({ id: h.id, side: h.side, cpuS: usage[i].cpu - baseline[i].cpu,
        rssMB: usage[i].rss / 2 ** 20, procs: usage[i].procs, processes: usage[i].processes }));
      const elapsedS = (at - t0) / 1000;
      const rec = { kind: "sample", phase, atMs: epoch(at), t: Math.round(elapsedS), elapsedS, rows };
      if (tick > 0 && tick % 6 === 0 && delay < durationMs) Object.assign(rec, await context(pids));
      append("idle.jsonl", rec);
      if (delay === durationMs) break;
    }
  };
  const queryPair = async (phase, order) => {
    const statuses = await Promise.all(ds.map(({ h }) => ipc(h.sock, { cmd: "status" }, { timeoutMs: 2000 })));
    const load = load1();
    const rows = [];
    for (const i of order) {
      const { h, d } = ds[i];
      const status = statuses[i];
      rows.push({ id: h.id, side: h.side, pid: d.pid, watchesSettled: watchesSettled(status, names, h),
        versionCleanup: status?.versionCleanup ?? null, boundedMaintenance: status?.boundedMaintenance ?? null,
        ...await firstSearch(h, "gmax") });
    }
    append("idle.jsonl", { kind: "query", phase, gate: { load1: load, gatePassed: load < 4, gateWaitS: 0 }, rows });
    log("idle", phase, "query", rows.map(r => `${r.side} ${Math.round(r.firstSearchMs)}ms (${r.hits} hits)`).join(", "));
    return rows.every(r => r.firstSearchOk);
  };
  await samplePhase("cold", minutes * 60_000);
  const coldOk = await queryPair("cold", [0, 1]);
  await samplePhase("warm", warmMinutes * 60_000);
  const warmOk = await queryPair("warm", [1, 0]);
  for (const { h, d } of ds) {
    append("idle.jsonl", { kind: "stop", id: h.id, side: h.side, ...await measureStop(h, d) });
  }
  append("idle.jsonl", { kind: "end", tree: treeFingerprint(), coldOk, warmOk });
  if (!coldOk || !warmOk) throw new Error("Idle search failed. See idle.jsonl");
}

for (const sig of ["SIGINT", "SIGTERM"]) process.once(sig, async () => {
  await stopAll();
  process.exit(1);
});
try {
  if (args._[0] === "starts") await starts();
  else if (args._[0] === "run") await runOne();
  else if (args._[0] === "idle") await idle();
  else if (args._[0] === "paired-search") await pairedSearch();
  else throw new Error("usage: bench.mjs run|idle|starts|paired-search ...");
} finally {
  await stopAll();
}
process.exit(0);
