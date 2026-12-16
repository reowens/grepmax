#!/usr/bin/env node
// Reads data/*.jsonl and data/live-24h.json, writes data/results.json, the
// results table as Markdown (results.md) and 1 SVG per area in charts/.
// No dependencies. Each SVG carries its own light and dark colors and
// follows prefers-color-scheme.
//
//   node benchmark/rust-vs-node/chart.mjs
import * as fs from "node:fs";
import * as path from "node:path";
import { DATA, HERE, stats } from "./lib.mjs";

const CHARTS = process.env.BENCH_CHARTS ? path.resolve(process.env.BENCH_CHARTS) : path.join(process.env.BENCH_DATA ? DATA : HERE, "charts");
fs.mkdirSync(CHARTS, { recursive: true });
const read = (f) => {
  const file = path.join(DATA, f);
  if (!fs.existsSync(file)) return [];
  return fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line));
};
const SIDES = ["node", "rust"];
const med = (xs) => stats(xs)?.median ?? NaN;

// --- Collect ---------------------------------------------------------------

// Each metric: { node: [per-run values], rust: [...] }. A run's value is the
// median of its repetitions; the table shows the median over runs and the spread.
const M = {};
const put = (key, side, v, meta) => {
  if (!Number.isFinite(v)) return;
  M[key] ??= { node: [], rust: [], ...meta };
  M[key][side].push(v);
};

// A block counts only when its own load gate passed (1-minute load under 4
// before it started); the rest are listed in the load table, not counted.
const quiet = (r) => r.gate?.gatePassed === true;
const loadRows = [];
function eligible(block, r, valid = true) {
  const counted = quiet(r) && valid;
  loadRows.push({ block, id: r.id ?? `run ${r.run}`, side: r.side ?? "both", gate: r.gate,
    end: r.ctx?.load1, endTop: r.ctx?.top, counted });
  return counted;
}

// Keep fresh and indexed trials separate. Require both members of each
// pair, and sum ping + query per launch before computing the median.
const starts = read("starts.jsonl");
const groups = new Map();
const shutdownStages = new Map();
function recordShutdownStages(r, condition) {
  for (const line of r.stopStages ?? []) {
    const m = /\[gmaxd\] bench shutdown ([^:]+): (\d+(?:\.\d+)?) ms$/.exec(line);
    if (!m) continue;
    const [, stage, ms] = m;
    const key = `${condition}/${stage}`;
    if (!shutdownStages.has(key)) shutdownStages.set(key, { condition, stage, values: [] });
    shutdownStages.get(key).values.push(Number(ms));
  }
}
for (const row of starts) {
  const id = row.kind + "/" + row.pair;
  if (!groups.has(id)) groups.set(id, []);
  groups.get(id).push(row);
}
for (const pair of groups.values()) {
  const valid = pair.length === 2 && SIDES.every(side => pair.some(r => r.side === side)) &&
    pair.every(r => quiet(r) && r.stopOk !== false && r.stopMs > 0 && r.readyMs > 0 &&
      (r.kind === "empty" || (r.firstSearchOk && r.firstSearchMs > 0)));
  for (const r of pair) {
    if (!eligible(r.kind + " startup " + r.pair, r, valid)) continue;
    const metric = (key, label, value) => put(key, r.side, value, { label, unit: "ms", area: "daemon" });
    if (r.kind === "empty") metric("daemon.cold", "Daemon start on an empty home", r.readyMs);
    else {
      metric("restart.ready", "Indexed daemon launch to ready", r.readyMs);
      metric("restart.first", "First search after ready", r.firstSearchMs);
      metric("restart.total", "Indexed launch to first successful search", r.readyMs + r.firstSearchMs);
      metric("restart.stop", "Indexed daemon stop immediately after first result", r.stopMs);
      recordShutdownStages(r, "Immediately after first result");
    }
  }
}

// Index rows: the gmax repo alone (names = gmax) and express and lodash
// together (names = express,lodash). The full index is the sum of the 2
// medians, since a run started from a snapshot indexes only express and lodash.
for (const r of read("index.jsonl")) {
  const key = (r.names ?? []).join(",");
  if (!eligible(`index ${key}`, r, r.names?.every(n => r.per?.[n]?.ok) === true)) continue;
  const full = key === "gmax,express,lodash";
  if ((full || key === "express,lodash") && Object.values(r.chunks ?? {}).length === 3 &&
      Object.values(r.chunks).every(n => n > 0) && Number.isFinite(r.chunksAll)) put("index.chunks", r.side, r.chunksAll, { label: "Chunks indexed (gmax repo, express, lodash)", unit: "chunks", area: "info" });
  if (full) {
    put("index.wall", r.side, r.wallMs / 1000, { label: "Full index, wall time", unit: "s", area: "index" });
    put("index.cpu", r.side, r.cpuS, { label: "Full index, CPU time", unit: "CPU s", area: "index" });
    put("index.rss", r.side, r.peakRssMB, { label: "Full index, peak memory (process tree RSS)", unit: "MiB", area: "index" });
    if (!starts.length) put("daemon.cold", r.side, r.coldStartMs, { label: "Daemon start on an empty home", unit: "ms", area: "daemon" });
    continue;
  }
  const part = key === "gmax" ? ["g", "Index the gmax repo"] : key === "express,lodash" ? ["el", "Index express and lodash"] : null;
  if (!part) continue;
  put(`index.${part[0]}.wall`, r.side, r.wallMs / 1000, { label: `${part[1]}, wall time`, unit: "s", area: `index-${part[0]}` });
  put(`index.${part[0]}.cpu`, r.side, r.cpuS, { label: `${part[1]}, CPU time`, unit: "CPU s", area: `index-${part[0]}` });
  put(`index.${part[0]}.rss`, r.side, r.peakRssMB, { label: `${part[1]}, peak memory`, unit: "MiB", area: `index-${part[0]}` });
  if (key === "gmax" && !starts.length) put("daemon.cold", r.side, r.coldStartMs, { label: "Daemon start on an empty home", unit: "ms", area: "daemon" });
}
for (const side of SIDES)
  for (const [k, label, unit, f] of [["wall", "Full index (sum of the 2 medians), wall time", "s", (a, b) => a + b], ["cpu", "Full index (sum of the 2 medians), CPU time", "CPU s", (a, b) => a + b], ["rss", "Full index, peak memory (process tree RSS)", "MiB", Math.max]]) {
    const g = M[`index.g.${k}`]?.[side] ?? [], e = M[`index.el.${k}`]?.[side] ?? [];
    if (g.length && e.length) put(`index.${k}`, side, f(med(g), med(e)), { label, unit, area: "index" });
  }
const paired = read("paired-search.jsonl");
const validSearch = r => r.queries > 0 && [r.pass1, r.pass2].every(p => p?.n === r.queries && !p.failed && !p.empty);
const searchPairs = new Map();
for (const r of paired) {
  if (!searchPairs.has(r.pairId)) searchPairs.set(r.pairId, []);
  searchPairs.get(r.pairId).push(r);
}
const complete = [...searchPairs.values()].findLast(pair => pair.length === 2 && SIDES.every(side => pair.some(r => r.side === side)) &&
  pair.every(r => quiet(r) && validSearch(r) && r.queries === pair[0].queries));
for (const r of [...read("search.jsonl"), ...paired]) {
  const matched = paired.includes(r);
  const label = matched ? "paired search after edits" : "search after indexing";
  if (!eligible(label, r, matched ? complete?.includes(r) ?? false : !complete && validSearch(r))) continue;
  const what = matched ? "Paired search" : "Search";
  put("search.p50", r.side, r.pass2.median, { label: `${what} p50 over ${r.queries} eval queries`, unit: "ms", area: "search" });
  put("search.p95", r.side, r.pass2.p95, { label: `${what} p95 over ${r.queries} eval queries`, unit: "ms", area: "search" });
  put("search.cold.p50", r.side, r.pass1.median, { label: `${what} p50, first pass`, unit: "ms", area: "search" });
}
const edits = read("edit.jsonl");
const editMatch = r => JSON.stringify(r.coverage?.map(f => [f.path, f.token]));
const validEdit = r => r.missing === 0 && Number.isFinite(r.allMs) &&
  (r.phase === undefined || (r.files === (r.phase === "burst" ? 100 : 1) && r.coverage?.length === r.files &&
    r.coverage.every(f => Number.isFinite(f.observedMs))));
for (const r of edits) {
  const phase = r.phase ?? "burst";
  const comparable = r.phase === undefined || SIDES.every(side => edits.some(other =>
    other.side === side && other.pin === r.pin && other.gmaxd === r.gmaxd && other.phase === phase &&
    editMatch(other) === editMatch(r) && quiet(other) && validEdit(other)));
  if (!eligible(`${phase} edit (${r.files - r.missing} of ${r.files} searchable)`, r, validEdit(r) && comparable)) continue;
  if (phase === "single") {
    put("edit.single", r.side, r.allMs, { label: "Single watched edit until searchable", unit: "ms", area: "daemon" });
    continue;
  }
  put("edit.all", r.side, r.allMs / 1000, { label: "100-file edit until every file is searchable", unit: "s", area: "daemon" });
  if (Number.isFinite(r.firstMs)) put("edit.first", r.side, r.firstMs / 1000, { label: "100-file edit until first file is searchable", unit: "s", area: "daemon" });
  if (Number.isFinite(r.p50Ms)) put("edit.p50", r.side, r.p50Ms / 1000, { label: "100-file edit until 50 files are searchable", unit: "s", area: "daemon" });
  put("edit.write", r.side, r.writeMs, { label: "100-file edit, client writes", unit: "ms", area: "daemon" });
  put("edit.cpu", r.side, r.cpuS, { label: "100-file edit, daemon and worker CPU", unit: "CPU s", area: "daemon" });
}
for (const r of read("restart.jsonl")) {
  const settled = r.stopCondition === "settled-watches";
  const valid = r.firstSearchOk === true && r.stopOk !== false && r.stopMs > 0 && (!settled || r.watchSettleMs >= 1000);
  if (!eligible(settled ? "restart after watches settled" : "restart", r, valid)) continue;
  // Only this record times an actual running-to-running handover.
  // The paired trials stop each process *after* its first search.
  put("restart.cycle", r.side, r.stopMs + r.readyMs + r.firstSearchMs,
    { label: "Stop running daemon, relaunch and get first result", unit: "ms", area: "daemon" });
  if (settled) {
    put("restart.stop.settled", r.side, r.stopMs, { label: "Daemon stop after watches settled", unit: "ms", area: "daemon" });
    recordShutdownStages(r, "After watches settled");
  }
  if (starts.some(x => x.kind === "indexed")) continue;
  put("restart.total", r.side, r.readyMs + r.firstSearchMs, { label: "Indexed launch to first successful search", unit: "ms", area: "daemon" });
  put("restart.ready", r.side, r.readyMs, { label: "Daemon restart until ready (indexed home)", unit: "ms", area: "daemon" });
  if (!settled) put("restart.stop", r.side, r.stopMs, { label: "Daemon stop (SIGTERM to exit)", unit: "ms", area: "daemon" });
  put("restart.first", r.side, r.firstSearchMs, { label: "First search after restart", unit: "ms", area: "daemon" });
}
for (const r of read("clients.jsonl")) {
  if (!eligible("clients", r, r.handedOffToNode === 0 && r.version.every(x => x.ok) && r.search.every(x => x.ok) &&
      r.mcp.every(x => x.initOk && Object.values(x.tools).every(tool => tool.ok)))) continue;
  const ok = (xs) => xs.filter((x) => x.ok).map((x) => x.ms);
  put("cli.version", r.side, med(ok(r.version)), { label: "CLI start (gmax --version)", unit: "ms", area: "client" });
  put("cli.search", r.side, med(ok(r.search)), { label: "gmax search --agent, daemon ready", unit: "ms", area: "client" });
  put("mcp.init", r.side, med(r.mcp.filter((m) => m.initOk).map((m) => m.initMs)), { label: "MCP server start to initialize answer", unit: "ms", area: "client" });
  for (const t of ["semantic_search", "trace_calls", "code_skeleton"])
    put(`mcp.${t}`, r.side, med(r.mcp.map((m) => m.tools[t]).filter((x) => x?.ok).map((x) => x.ms)), { label: `MCP ${t} call`, unit: "ms", area: "client" });
  put("mcp.rss.init", r.side, med(r.mcp.map((m) => m.initRssMB)), { label: "MCP server memory after initialize", unit: "MiB", area: "mcpmem" });
  put("mcp.rss.end", r.side, med(r.mcp.map((m) => m.hwmMB)), { label: "MCP server peak memory after 3 tool calls", unit: "MiB", area: "mcpmem" });
}
for (const r of read("hooks.jsonl")) {
  if (!eligible("hooks", r, r.exit === 0 && r.rows.length > 0)) continue;
  for (const x of r.rows) {
    put(`hook.${x.hook}`, "node", x.nodeMs, { label: `Hook ${x.hook}`, unit: "ms", area: "hook" });
    put(`hook.${x.hook}`, "rust", x.rustMs, { label: `Hook ${x.hook}`, unit: "ms", area: "hook" });
  }
}

// Idle windows share a start, then the first matched query warms both homes.
const idle = read("idle.jsonl");
const idleStart = idle.findLast((r) => r.kind === "start");
const idleRun = idleStart ? idle.slice(idle.lastIndexOf(idleStart)) : [];
const idleSeries = {};
const idleCoverage = [];
const idleQueryRows = [];
const completeIdle = idleRun.at(-1)?.kind === "end";
const matchedIdle = rows => rows?.length === 2 && SIDES.every(side => rows.some(r => r.side === side));
const successfulIdleQuery = r => matchedIdle(r?.rows) && r.rows.every(x => x.firstSearchOk && x.hits > 0 && x.firstSearchMs > 0);
const warmed = successfulIdleQuery(idleRun.find(r => r.kind === "query" && r.phase === "cold"));
for (const phase of idleStart?.warmMinutes ? ["cold", "warm"] : idleStart ? ["cold"] : []) {
  const samples = idleRun.filter(r => r.kind === "sample" && (r.phase ?? "cold") === phase);
  const valid = completeIdle && samples.length >= 2 && (phase === "cold" || warmed) && samples.every(r =>
    matchedIdle(r.rows) && r.rows.every(row => Number.isFinite(row.cpuS) && Number.isFinite(row.rssMB)));
  const runId = idleStart.ids.join(",");
  const label = idleStart.warmMinutes ? `${phase} idle` : "idle";
  const usable = eligible(`${label} (${samples.length} samples per side)`, { id: runId, gate: idleStart.gate }, valid);
  const query = idleRun.find(r => r.kind === "query" && r.phase === phase);
  const prefix = phase === "cold" ? "idle" : "idle.warm";
  if (query) {
    const countQuery = eligible(`first query after ${label}`, { id: runId, gate: query.gate }, usable && successfulIdleQuery(query));
    for (const r of query.rows) {
      idleQueryRows.push({ ...r, phase, counted: countQuery });
      if (countQuery) put(`${prefix}.query`, r.side, r.firstSearchMs,
        { label: `First query after ${label}`, unit: "ms", area: "daemon" });
    }
  }
  if (!usable) continue;
  idleSeries[phase] = Object.fromEntries(SIDES.map(side => [side, samples.map(r => ({ ...r.rows.find(x => x.side === side), t: r.elapsedS ?? r.t }))]));
  for (const side of SIDES) {
    const pts = idleSeries[phase][side];
    const last = pts.at(-1);
    const metric = (key, description, v, unit = "MiB") => put(`${prefix}.${key}`, side, v, { label: `${label[0].toUpperCase()}${label.slice(1)} ${description}`, unit, area: "idle" });
    metric("cpu", "CPU, average over the window", (100 * last.cpuS) / last.t, "% of 1 core");
    metric("rss", "memory (process tree RSS), median", med(pts.map(p => p.rssMB)));
    const detailed = pts.filter(p => p.processes?.every(proc => !proc.exitedDuringSample && Number.isFinite(proc.status?.VmRSS) && Number.isFinite(proc.smapsRollup?.Pss)));
    if (!pts.some(p => p.processes)) continue;
    idleCoverage.push({ phase, side, count: detailed.length, total: pts.length });
    const total = (rows, f) => rows.reduce((n, x) => n + f(x), 0) / 1024;
    for (const [role, text] of [["daemon", "daemon"], ["worker", "embedding worker"], ["other", "other child"]]) {
      metric(`rss.${role}`, `${text} RSS, median`, med(detailed.map(p => total(p.processes.filter(x => x.role === role), x => x.status.VmRSS))));
    }
    metric("pss", "process tree PSS, median", med(detailed.map(p => total(p.processes, x => x.smapsRollup.Pss))));
    metric("pss.anon", "process tree anonymous PSS, median", med(detailed.map(p => total(p.processes, x => x.smapsRollup.Pss_Anon))));
    metric("pss.file", "process tree file-backed PSS, median", med(detailed.map(p => total(p.processes, x => x.smapsRollup.Pss_File))));
  }
}

const rows = Object.entries(M).map(([key, m]) => {
  const n = stats(m.node), r = stats(m.rust);
  return { key, label: m.label, unit: m.unit, area: m.area, node: n, rust: r, ratio: n && r && r.median !== 0 ? n.median / r.median : null };
});
fs.writeFileSync(path.join(DATA, "results.json"), `${JSON.stringify(rows, null, 1)}\n`);

const fmt = (v) => (v === undefined || v === null || !Number.isFinite(v) ? "-" : Number.isInteger(v) ? v.toLocaleString("en-US") : v >= 100 ? Math.round(v).toLocaleString("en-US") : v >= 10 ? v.toFixed(1) : v.toFixed(2));
const cell = (s) => !s || s.n === 1 ? fmt(s?.median) : `${fmt(s.median)} (${fmt(s.min)} to ${fmt(s.max)}, n=${s.n})`;
const md = ["# Node and Rust measurements", "",
  "Each value summarizes one block unless a range and sample count appear beside the median. CLI, MCP and hook timings use medians within each block. Ratios use unrounded values. For time and memory, a ratio above 1 favors Rust.", "",
  "| Measure | Unit | Node | Rust | Count (Node / Rust) | Node / Rust |", "|---|---|---:|---:|---:|---:|"];
for (const r of rows) md.push(`| ${r.label} | ${r.unit} | ${cell(r.node)} | ${cell(r.rust)} | ${r.node?.n ?? 0} / ${r.rust?.n ?? 0} | ${r.ratio ? `${r.ratio.toFixed(2)}x` : "-"} |`);
if (shutdownStages.size) {
  md.push("", "## Rust shutdown stages", "",
    "Stage timings cover work inside the daemon. The stop above measures SIGTERM to process exit.", "",
    "| Stop condition | Stage | Median (ms) | Min (ms) | Max (ms) | Count |", "|---|---|---:|---:|---:|---:|");
  for (const { condition, stage, values } of shutdownStages.values()) {
    const s = stats(values);
    md.push(`| ${condition} | ${stage} | ${fmt(s.median)} | ${fmt(s.min)} | ${fmt(s.max)} | ${s.n} |`);
  }
}
if (idleCoverage.length) {
  md.push("", "## Idle process memory", "",
    "Idle sampling records PID and process start ticks, `/proc/<pid>/status` memory, and `/proc/<pid>/smaps_rollup` memory. PSS apportions shared pages. A sample with missing per-process memory can still contribute its process tree RSS.", "",
    "| Phase | Side | Samples with both memory reads | Samples |", "|---|---|---:|---:|");
  for (const r of idleCoverage) md.push(`| ${r.phase} | ${r.side} | ${r.count} | ${r.total} |`);
  md.push("", "| Phase | Side | Process | PID | Samples seen | RSS first → last (MiB) | Anonymous RSS first → last (MiB) | PSS first → last (MiB) |", "|---|---|---|---:|---:|---:|---:|---:|");
  for (const [phase, series] of Object.entries(idleSeries)) {
    for (const side of SIDES) {
      const processes = new Map();
      for (const sample of series[side]) {
        for (const p of sample.processes ?? []) {
          const key = `${p.pid}/${p.startedTicks}`;
          if (!processes.has(key)) processes.set(key, []);
          processes.get(key).push(p);
        }
      }
      for (const observations of processes.values()) {
        const first = observations[0], last = observations.at(-1);
        const range = (f) => `${fmt(f(first) / 1024)} → ${fmt(f(last) / 1024)}`;
        md.push(`| ${phase} | ${side} | ${first.role} (${first.comm}) | ${first.pid} | ${observations.length} | ${range(p => p.status?.VmRSS)} | ${range(p => p.status?.RssAnon)} | ${range(p => p.smapsRollup?.Pss)} |`);
      }
    }
  }
}
if (idleQueryRows.length) {
  md.push("", "## Query after each idle window", "",
    "Each pair uses the same query. The search after cold idle warms both daemons. The second pair reverses the order.", "",
    "| Phase | Side | First query (ms) | Hits | Watches settled at query | Latest version cleanup | Counted |", "|---|---|---:|---:|---|---|---|");
  for (const r of idleQueryRows) {
    const cleanup = [r.versionCleanup?.status, r.versionCleanup?.reason].filter(Boolean).join(" – ").replace(/[\r\n]+/g, " ").replaceAll("|", "\\|") || "-";
    md.push(`| ${r.phase} | ${r.side} | ${fmt(r.firstSearchMs)} | ${r.hits} | ${r.watchesSettled ? "yes" : "no"} | ${cleanup} | ${r.counted ? "yes" : "no"} |`);
  }
}
md.push("", "## Load and exclusions", "",
  "Each block requires a one-minute load average below 4 at entry and successful observations. Startup trials share the reading at the beginning of their block. Load at the end includes the daemon's work.",
  ...(complete ? ["", "The matched post-edit search pair replaces both post-index search blocks."] : []),
  "", "| Run | Side | Block | Load at gate | Waited | Load at end | Top other at gate | Top other at end | Counted |", "|---|---|---|---|---|---|---|---|---|");
for (const l of loadRows) {
  const top = (t) => (t ? `${t.comm} ${Math.round(t.cpuPct)}%` : "-");
  md.push(`| ${l.id} | ${l.side} | ${l.block} | ${fmt(l.gate?.load1)} | ${l.gate?.gateWaitS ?? "-"} s | ${fmt(l.end)} | ${top(l.gate?.top?.[0])} | ${top(l.endTop?.[0])} | ${l.counted ? "yes" : "no"} |`);
}
fs.writeFileSync(path.join(process.env.BENCH_CHARTS || process.env.BENCH_DATA ? CHARTS : HERE, "results.md"), `${md.join("\n")}\n`);

// --- SVG ---------------------------------------------------------------------

// A chart with no counted data is not drawn; its old file is removed at the end.
const written = new Set();
const writeChart = (file, body) => { fs.writeFileSync(path.join(CHARTS, file), body); written.add(file); };

// Reference categorical slots 1 and 2 (blue, orange), slot 3 (aqua) for a
// second live Rust run; text in text inks, never the series color.
const STYLE = `<style>
  svg { --surface:#ffffff; --text:#191919; --muted:#666666; --grid:#e4e4e4; --node:#257de0; --rust:#f47230; --rust2:#00b894; font-family: system-ui, -apple-system, "Segoe UI", sans-serif; }
  @media (prefers-color-scheme: dark) { svg { --surface:#191919; --text:#efefef; --muted:#9c9c9c; --grid:#333333; --node:#338ced; --rust:#e76624; --rust2:#00a888; } }
  .bg { fill: var(--surface); } .t { fill: var(--text); } .m { fill: var(--muted); } .g { stroke: var(--grid); }
  .node { fill: var(--node); } .rust { fill: var(--rust); } .rust2 { fill: var(--rust2); }
  .ln-node { stroke: var(--node); } .ln-rust { stroke: var(--rust); } .ln-rust2 { stroke: var(--rust2); }
  .wk { stroke: var(--text); stroke-opacity: .55; }
  text { font-size: 12px; } .h1 { font-size: 15px; font-weight: 600; } .h2 { font-size: 13px; font-weight: 600; }
</style>`;
const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;");
const svg = (w, h, body, title) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" role="img" aria-label="${esc(title)}">\n<title>${esc(title)}</title>\n${STYLE}\n<rect class="bg" width="${w}" height="${h}" rx="8"/>\n${body}\n</svg>\n`;
const legend = (x, y, items) =>
  items.map(([cls, name], i) => `<rect class="${cls}" x="${x + i * 110}" y="${y - 9}" width="12" height="12" rx="3"/><text class="t" x="${x + i * 110 + 18}" y="${y + 1}">${esc(name)}</text>`).join("");
const niceMax = (v) => { const p = 10 ** Math.floor(Math.log10(v || 1)); return Math.ceil((v || 1) / p) * p; };

/** Horizontal paired bars, 1 row per measure; whiskers show the min to max spread over runs. */
function pairChart(file, title, subtitle, list, { log = false } = {}) {
  const W = 760, left = 250, right = 120, rowH = 46, top = 74;
  const H = top + list.length * rowH + 40;
  const maxV = Math.max(...list.flatMap((r) => [r.node?.max ?? 0, r.rust?.max ?? 0]));
  const lo = log ? 10 ** Math.floor(Math.log10(Math.max(0.1, Math.min(...list.flatMap((r) => [r.node?.min ?? Infinity, r.rust?.min ?? Infinity]))))) : 0;
  const hi = log ? 10 ** Math.ceil(Math.log10(maxV || 1)) : niceMax(maxV);
  const X = (v) => left + (W - left - right) * (log ? (Math.log10(Math.max(v, lo)) - Math.log10(lo)) / (Math.log10(hi) - Math.log10(lo)) : v / hi);
  let b = `<text class="t h1" x="16" y="26">${esc(title)}</text><text class="m" x="16" y="45">${esc(subtitle)}</text>${legend(W - 240, 26, [["node", "Node"], ["rust", "Rust"]])}`;
  const ticks = log ? Array.from({ length: Math.round(Math.log10(hi / lo)) + 1 }, (_, i) => lo * 10 ** i) : [0, 0.25, 0.5, 0.75, 1].map((f) => f * hi);
  for (const t of ticks) b += `<line class="g" x1="${X(t)}" x2="${X(t)}" y1="${top - 8}" y2="${H - 34}"/><text class="m" x="${X(t)}" y="${H - 18}" text-anchor="middle">${fmt(t)}</text>`;
  list.forEach((r, i) => {
    const y = top + i * rowH;
    b += `<text class="t" x="${left - 12}" y="${y + 19}" text-anchor="end">${esc(r.label)}</text>`;
    for (const [j, side] of SIDES.entries()) {
      const s = r[side];
      if (!s) continue;
      const by = y + j * 16 + 2, x1 = X(s.median);
      b += `<rect class="${side}" x="${left}" y="${by}" width="${Math.max(2, x1 - left)}" height="12" rx="4"><title>${side === "node" ? "Node" : "Rust"}: ${fmt(s.median)} ${r.unit} (median of ${s.n}; ${fmt(s.min)} to ${fmt(s.max)})</title></rect>`;
      if (s.n > 1 && s.max > s.min) b += `<line class="wk" x1="${X(s.min)}" x2="${X(s.max)}" y1="${by + 6}" y2="${by + 6}" stroke-width="1.5"/>`;
      b += `<text class="t" x="${Math.max(x1, X(s.max)) + 6}" y="${by + 10}">${fmt(s.median)} ${esc(r.unit)}</text>`;
    }
  });
  b += `<text class="m" x="${W - 16}" y="${H - 18}" text-anchor="end">${log ? "log scale" : ""}</text>`;
  writeChart(file, svg(W, H, b, title));
}

/** Small multiples: 1 panel per measure, each with its own linear axis. */
function panels(file, title, subtitle, list) {
  const W = 760, cols = Math.min(3, list.length), pw = (W - 32) / cols, ph = 170, top = 70;
  const H = top + Math.ceil(list.length / cols) * (ph + 20) + 10;
  let b = `<text class="t h1" x="16" y="26">${esc(title)}</text><text class="m" x="16" y="45">${esc(subtitle)}</text>${legend(W - 240, 26, [["node", "Node"], ["rust", "Rust"]])}`;
  list.forEach((r, i) => {
    const x0 = 16 + (i % cols) * pw, y0 = top + Math.floor(i / cols) * (ph + 20);
    const hi = niceMax(Math.max(r.node?.max ?? 0, r.rust?.max ?? 0));
    const base = y0 + ph - 26, plotH = ph - 92;
    b += `<text class="t h2" x="${x0 + 8}" y="${y0 + 14}">${esc(r.short ?? r.label)}</text><text class="m" x="${x0 + 8}" y="${y0 + 30}">${esc(r.unit)}${r.ratio ? `, Node / Rust ${r.ratio.toFixed(2)}x` : ""}</text>`;
    b += `<line class="g" x1="${x0 + 8}" x2="${x0 + pw - 16}" y1="${base}" y2="${base}"/>`;
    for (const [j, side] of SIDES.entries()) {
      const s = r[side];
      if (!s) continue;
      const bw = 44, bx = x0 + 40 + j * (bw + 50), h = (plotH * s.median) / hi;
      b += `<rect class="${side}" x="${bx}" y="${base - h}" width="${bw}" height="${Math.max(2, h)}" rx="4"><title>${side === "node" ? "Node" : "Rust"}: ${fmt(s.median)} ${r.unit} (median of ${s.n}; ${fmt(s.min)} to ${fmt(s.max)})</title></rect>`;
      if (s.n > 1 && s.max > s.min) b += `<line class="wk" x1="${bx + bw / 2}" x2="${bx + bw / 2}" y1="${base - (plotH * s.max) / hi}" y2="${base - (plotH * s.min) / hi}" stroke-width="1.5"/>`;
      b += `<text class="t" x="${bx + bw / 2}" y="${base - Math.max(h, (plotH * s.max) / hi) - 6}" text-anchor="middle">${fmt(s.median)}</text><text class="m" x="${bx + bw / 2}" y="${base + 16}" text-anchor="middle">${side === "node" ? "Node" : "Rust"}</text>`;
    }
  });
  writeChart(file, svg(W, H, b, title));
}

/** Line panels over time; series = [{cls, name, pts:[{x,y}], dots}] per panel. */
function lines(file, title, subtitle, panelsList, legendItems, xLabel) {
  const W = 760, ph = 200, top = 70, left = 64, right = 24;
  const H = top + panelsList.length * (ph + 24) + 16;
  let b = `<text class="t h1" x="16" y="26">${esc(title)}</text><text class="m" x="16" y="45">${esc(subtitle)}</text>${legend(W - 20 - legendItems.length * 110, 26, legendItems)}`;
  panelsList.forEach((p, i) => {
    const y0 = top + i * (ph + 24), base = y0 + ph - 30, plotH = ph - 56;
    const all = p.series.flatMap((s) => s.pts).filter(q => Number.isFinite(q.y));
    const xMax = Math.max(...all.map((q) => q.x), 1), yMax = niceMax(Math.max(...all.map((q) => q.y), 0) * 1.05);
    const X = (x) => left + ((W - left - right) * x) / xMax, Y = (y) => base - (plotH * y) / yMax;
    b += `<text class="t h2" x="16" y="${y0 + 12}">${esc(p.title)}</text>`;
    for (const f of [0, 0.5, 1]) b += `<line class="g" x1="${left}" x2="${W - right}" y1="${Y(f * yMax)}" y2="${Y(f * yMax)}"/><text class="m" x="${left - 6}" y="${Y(f * yMax) + 4}" text-anchor="end">${fmt(f * yMax)}</text>`;
    for (const f of [0, 0.25, 0.5, 0.75, 1]) b += `<text class="m" x="${X(f * xMax)}" y="${base + 16}" text-anchor="middle">${fmt(f * xMax)}</text>`;
    b += `<text class="m" x="${W - right}" y="${base + 30}" text-anchor="end">${esc(xLabel)}</text>`;
    for (const s of p.series) {
      const pts = s.pts.filter((q) => Number.isFinite(q.y));
      if (s.dots) for (const q of pts) b += `<circle class="${s.cls}" cx="${X(q.x)}" cy="${Y(q.y)}" r="4"/>`;
      else {
        // Break the line where samples are more than 3 steps apart (a restart or a gap).
        let d = "", prev = null;
        const gap = 3 * med(pts.slice(1).map((q, k) => q.x - pts[k].x));
        for (const q of pts) { d += `${!prev || q.x - prev.x > gap ? "M" : "L"}${X(q.x).toFixed(1)},${Y(q.y).toFixed(1)}`; prev = q; }
        b += `<path class="ln-${s.cls}" d="${d}" fill="none" stroke-width="2" stroke-linejoin="round"><title>${esc(s.name)}</title></path>`;
      }
    }
  });
  writeChart(file, svg(W, H, b, title));
}

const pick = (...keys) => keys.map((k) => rows.find((r) => r.key === k)).filter(Boolean);
const area = (a) => rows.filter((r) => r.area === a);


const client = [...area("client"), ...area("hook")];
if (client.length) pairChart("client-latency.svg", "Client latency, Node against Rust", `Median per client and hook. Hooks use a simulated daemon.`, client, { log: true });
if (area("mcpmem").length) panels("mcp-memory.svg", "MCP server memory per server", "Resident memory of 1 gmax mcp process; median of 3 runs", area("mcpmem").map((r) => ({ ...r, short: r.key === "mcp.rss.init" ? "After initialize" : "Peak after 3 tool calls" })));
if (area("index").length || area("index-el").length || area("index-g").length)
  panels(
    "indexing.svg",
    "Indexing from an empty index",
    `Gmax, Express and Lodash. Memory includes child processes.`,
    [...area("index"), ...area("index-g"), ...area("index-el")].map((r) => ({ ...r, short: r.label.replace(/^Full index \(sum of the 2 medians\), /, "All 3: ").replace(/^Full index, /, "All 3: ").replace(/^Index the gmax repo, /, "gmax repo: ").replace(/^Index express and lodash, /, "express + lodash: ").replace(" (process tree RSS)", "") })),
  );
const timings = {
  "daemon.cold": "Empty store to ready", "restart.ready": "Indexed store to ready",
  "restart.first": "First search after ready", "restart.total": "Launch to first result",
  "restart.stop": "Stop after first result", "restart.stop.settled": "Stop after watches settle", "restart.cycle": "Stop to next result",
  "search.p50": "Search p50", "search.p95": "Search p95", "edit.all": "100 edits searchable",
  "edit.p50": "50 edits searchable", "edit.single": "Single edit searchable",
  "idle.query": "Query after cold idle", "idle.warm.query": "Query after warm idle",
};
const sr = pick(...Object.keys(timings));
if (sr.length) panels("search-latency.svg", "Search, edits and restarts", "Daemon answers over the socket, the same client for both sides", sr.map(r => ({ ...r, short: timings[r.key] })));

// Idle and the live 24 h runs.
const idlePanels = [];
for (const [phase, series] of Object.entries(idleSeries)) {
  const cpuAt = (pts, k) => (k ? (100 * (pts[k].cpuS - pts[k - 1].cpuS)) / (pts[k].t - pts[k - 1].t) : NaN);
  const prefix = idleStart.warmMinutes ? `${phase[0].toUpperCase()}${phase.slice(1)} idle · ` : "";
  const panel = (title, f) => ({ title: prefix + title, series: SIDES.map(side => ({ cls: side, name: side,
    pts: series[side].map((p, k) => ({ x: p.t / 60, y: f(series[side], k) })) })) });
  idlePanels.push(panel("Process tree RSS, MiB", (pts, k) => pts[k].rssMB), panel("CPU, % of 1 core per 10 s", cpuAt));
}
if (idlePanels.length) lines("idle.svg", "Idle daemon with 3 projects watched", "Both implementations ran concurrently. Time resets at the start of each window.", idlePanels, [["node", "Node"], ["rust", "Rust"]], "minutes");
let live = null;
try { live = JSON.parse(fs.readFileSync(path.join(DATA, "live-24h.json"), "utf8")); } catch {}
if (live) {
  const ser = (k, f) => live[k].series.map((p) => ({ x: p.h, y: f(p) }));
  lines(
    "live-24h.svg",
    "Live daemon, uncontrolled",
    `Real sessions on the workstation, sampled each minute. Node: ${live.node.samples} samples only.`,
    [
      { title: "Memory of the daemon's cgroup, MB", series: [{ cls: "rust", name: "Rust run A", pts: ser("rust-a", (p) => p.cgroupRssMB) }, { cls: "rust2", name: "Rust run B", pts: ser("rust-b", (p) => p.cgroupRssMB) }, { cls: "node", name: "Node", pts: ser("node", (p) => p.cgroupRssMB), dots: true }] },
      { title: "CPU, cores (per-minute average)", series: [{ cls: "rust", name: "Rust run A", pts: ser("rust-a", (p) => p.cores) }, { cls: "rust2", name: "Rust run B", pts: ser("rust-b", (p) => p.cores) }, { cls: "node", name: "Node", pts: ser("node", (p) => p.cores), dots: true }] },
    ],
    [["rust", "Rust run A"], ["rust2", "Rust run B"], ["node", "Node"]],
    "hours",
  );
}
for (const f of ["client-latency.svg", "mcp-memory.svg", "indexing.svg", "search-latency.svg", "idle.svg", "live-24h.svg"])
  if (!written.has(f)) fs.rmSync(path.join(CHARTS, f), { force: true });
console.log(md.join("\n"));
if (live) for (const k of ["rust-a", "rust-b", "node"]) console.log(`live ${k}: ${live[k].samples} samples over ${live[k].hours.toFixed(1)} h, ${live[k].builds.join(", ")}, ${live[k].restarts} restarts; cgroup RSS median ${fmt(live[k].rssMB.median)} MB (max ${fmt(live[k].rssMB.max)}); CPU median ${live[k].cpuCores?.median?.toFixed(2)} cores; probe median ${fmt(live[k].probeMs?.median)} ms`);
