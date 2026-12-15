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

const CHARTS = process.env.BENCH_CHARTS ? path.resolve(process.env.BENCH_CHARTS) : path.join(HERE, "charts");
fs.mkdirSync(CHARTS, { recursive: true });
const read = (f) => {
  try { return fs.readFileSync(path.join(DATA, f), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)); } catch { return []; }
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
const noteLoad = (block, r) => loadRows.push({ block, id: r.id ?? `run ${r.run}`, side: r.side ?? "both", gate: r.gate, end: r.ctx?.load1, endTop: r.ctx?.top, counted: quiet(r) });

// Index rows: the gmax repo alone (names = gmax) and express and lodash
// together (names = express,lodash). The full index is the sum of the 2
// medians, since a run started from a snapshot indexes only express and lodash.
for (const r of read("index.jsonl")) {
  const key = (r.names ?? []).join(",");
  noteLoad(`index ${key}`, r);
  if (key === "express,lodash" && Number.isFinite(r.chunksAll)) put("index.chunks", r.side, r.chunksAll, { label: "Chunks indexed (gmax repo, express, lodash)", unit: "chunks", area: "info" });
  if (!quiet(r)) continue;
  const part = key === "gmax" ? ["g", "Index the gmax repo"] : key === "express,lodash" ? ["el", "Index express and lodash"] : null;
  if (!part) continue;
  put(`index.${part[0]}.wall`, r.side, r.wallMs / 1000, { label: `${part[1]}, wall time`, unit: "s", area: `index-${part[0]}` });
  put(`index.${part[0]}.cpu`, r.side, r.cpuS, { label: `${part[1]}, CPU time`, unit: "CPU s", area: `index-${part[0]}` });
  put(`index.${part[0]}.rss`, r.side, r.peakRssMB, { label: `${part[1]}, peak memory`, unit: "MB", area: `index-${part[0]}` });
  if (key === "gmax") put("daemon.cold", r.side, r.coldStartMs, { label: "Daemon start on an empty home", unit: "ms", area: "daemon" });
}
for (const side of SIDES)
  for (const [k, label, unit, f] of [["wall", "Full index (sum of the 2 medians), wall time", "s", (a, b) => a + b], ["cpu", "Full index (sum of the 2 medians), CPU time", "CPU s", (a, b) => a + b], ["rss", "Full index, peak memory (process tree RSS)", "MB", Math.max]]) {
    const g = M[`index.g.${k}`]?.[side] ?? [], e = M[`index.el.${k}`]?.[side] ?? [];
    if (g.length && e.length) put(`index.${k}`, side, f(med(g), med(e)), { label, unit, area: "index" });
  }
for (const r of read("search.jsonl")) {
  noteLoad("search", r);
  if (!quiet(r)) continue;
  put("search.p50", r.side, r.pass2.median, { label: `Search p50 over ${r.queries} eval queries`, unit: "ms", area: "search" });
  put("search.p95", r.side, r.pass2.p95, { label: `Search p95 over ${r.queries} eval queries`, unit: "ms", area: "search" });
  put("search.cold.p50", r.side, r.pass1.median, { label: "Search p50, first pass after indexing", unit: "ms", area: "search" });
}
for (const r of read("edit.jsonl")) {
  noteLoad(`edit (${r.files - r.missing} of ${r.files} searchable)`, r);
  if (quiet(r) && r.allMs !== null) put("edit.all", r.side, r.allMs / 1000, { label: "100-file edit until every file is searchable", unit: "s", area: "daemon" });
}
for (const r of read("restart.jsonl")) {
  noteLoad("restart", r);
  if (!quiet(r)) continue;
  put("restart.ready", r.side, r.readyMs, { label: "Daemon restart until ready (indexed home)", unit: "ms", area: "daemon" });
  put("restart.stop", r.side, r.stopMs, { label: "Daemon stop (SIGTERM to exit)", unit: "ms", area: "daemon" });
  put("restart.first", r.side, r.firstSearchMs, { label: "First search after restart", unit: "ms", area: "daemon" });
}
for (const r of read("clients.jsonl")) {
  noteLoad("clients", r);
  if (!quiet(r)) continue;
  const ok = (xs) => xs.filter((x) => x.ok).map((x) => x.ms);
  put("cli.version", r.side, med(ok(r.version)), { label: "CLI start (gmax --version)", unit: "ms", area: "client" });
  put("cli.search", r.side, med(ok(r.search)), { label: "gmax search --agent, daemon ready", unit: "ms", area: "client" });
  put("mcp.init", r.side, med(r.mcp.filter((m) => m.initOk).map((m) => m.initMs)), { label: "MCP server start to initialize answer", unit: "ms", area: "client" });
  for (const t of ["semantic_search", "trace_calls", "code_skeleton"])
    put(`mcp.${t}`, r.side, med(r.mcp.map((m) => m.tools[t]).filter((x) => x?.ok).map((x) => x.ms)), { label: `MCP ${t} call`, unit: "ms", area: "client" });
  put("mcp.rss.init", r.side, med(r.mcp.map((m) => m.initRssMB)), { label: "MCP server memory after initialize", unit: "MB", area: "mcpmem" });
  put("mcp.rss.end", r.side, med(r.mcp.map((m) => m.hwmMB)), { label: "MCP server peak memory after 3 tool calls", unit: "MB", area: "mcpmem" });
}
for (const r of read("hooks.jsonl")) {
  noteLoad("hooks", r);
  if (!quiet(r)) continue;
  for (const x of r.rows) {
    put(`hook.${x.hook}`, "node", x.nodeMs, { label: `Hook ${x.hook}`, unit: "ms", area: "hook" });
    put(`hook.${x.hook}`, "rust", x.rustMs, { label: `Hook ${x.hook}`, unit: "ms", area: "hook" });
  }
}

// Idle: per home, CPU over the window and RSS at the end.
const idle = read("idle.jsonl");
const idleSeries = {};
const idleStart = idle.findLast((r) => r.kind === "start");
if (idleStart) noteLoad("idle", { id: idleStart.ids.join(","), side: "both", gate: idleStart.gate });
for (const r of idle.filter((x) => x.kind === "sample"))
  for (const row of r.rows) (idleSeries[row.id] ??= { side: row.side, pts: [] }).pts.push({ t: r.t, cpuS: row.cpuS, rssMB: row.rssMB });
for (const { side, pts } of Object.values(idleSeries)) {
  if (pts.length < 2) continue;
  const last = pts.at(-1);
  put("idle.cpu", side, (100 * last.cpuS) / last.t, { label: "Idle CPU, average over the window", unit: "% of 1 core", area: "idle" });
  put("idle.rss", side, med(pts.map((p) => p.rssMB)), { label: "Idle memory (process tree RSS), median", unit: "MB", area: "idle" });
}

const rows = Object.entries(M).map(([key, m]) => {
  const n = stats(m.node), r = stats(m.rust);
  return { key, label: m.label, unit: m.unit, area: m.area, node: n, rust: r, ratio: n && r ? n.median / r.median : null };
});
fs.writeFileSync(path.join(DATA, "results.json"), `${JSON.stringify(rows, null, 1)}\n`);

const fmt = (v) => (v === undefined || v === null || !Number.isFinite(v) ? "-" : Number.isInteger(v) ? v.toLocaleString("en-US") : v >= 100 ? Math.round(v).toLocaleString("en-US") : v >= 10 ? v.toFixed(1) : v.toFixed(2));
const cell = (s) => (s ? `${fmt(s.median)} (${fmt(s.min)} to ${fmt(s.max)}, n=${s.n})` : "-");
const md = ["| Measure | Unit | Node | Rust | Node / Rust |", "|---|---|---|---|---|"];
for (const r of rows) md.push(`| ${r.label} | ${r.unit} | ${cell(r.node)} | ${cell(r.rust)} | ${r.ratio ? `${r.ratio.toFixed(r.ratio >= 10 ? 0 : 1)}x` : "-"} |`);
md.push("", "Load per block: the 1-minute load average at the gate before the block and at its end (the end includes the daemon's own work), and the top other CPU user at the gate. Only blocks whose gate passed (load under 4) are counted above.", "", "| Run | Side | Block | Load at gate | Waited | Load at end | Top other at gate | Top other at end | Counted |", "|---|---|---|---|---|---|---|---|---|");
for (const l of loadRows) {
  const top = (t) => (t ? `${t.comm} ${Math.round(t.cpuPct)}%` : "-");
  md.push(`| ${l.id} | ${l.side} | ${l.block} | ${fmt(l.gate?.load1)} | ${l.gate?.gateWaitS ?? "-"} s | ${fmt(l.end)} | ${top(l.gate?.top?.[0])} | ${top(l.endTop?.[0])} | ${l.counted ? "yes" : "no"} |`);
}
fs.writeFileSync(path.join(process.env.BENCH_CHARTS ? CHARTS : HERE, "results.md"), `${md.join("\n")}\n`);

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
    b += `<text class="t h2" x="${x0 + 8}" y="${y0 + 14}">${esc(r.short ?? r.label)}</text><text class="m" x="${x0 + 8}" y="${y0 + 30}">${esc(r.unit)}${r.ratio ? `, Node / Rust ${r.ratio.toFixed(r.ratio >= 10 ? 0 : 1)}x` : ""}</text>`;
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
    const all = p.series.flatMap((s) => s.pts);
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
const nRuns = (k) => rows.find((r) => r.key === k)?.node?.n ?? 0;

const client = [...area("client"), ...area("hook")];
if (client.length) pairChart("client-latency.svg", "Client latency, Node against Rust", `Median of ${nRuns("cli.version") || 3} runs, whiskers show the spread; hooks against the harness's fake daemon`, client, { log: true });
if (area("mcpmem").length) panels("mcp-memory.svg", "MCP server memory per server", "Resident memory of 1 gmax mcp process; median of 3 runs", area("mcpmem").map((r) => ({ ...r, short: r.key === "mcp.rss.init" ? "After initialize" : "Peak after 3 tool calls" })));
if (area("index").length || area("index-el").length || area("index-g").length)
  panels(
    "indexing.svg",
    "Indexing from an empty index",
    `All 3: gmax repo, express and lodash (${fmt(med(M["index.chunks"]?.node ?? []))} chunks); process tree, workers included`,
    [...area("index"), ...area("index-g"), ...area("index-el")].map((r) => ({ ...r, short: r.label.replace(/^Full index \(sum of the 2 medians\), /, "All 3: ").replace(/^Full index, /, "All 3: ").replace(/^Index the gmax repo, /, "gmax repo: ").replace(/^Index express and lodash, /, "express + lodash: ").replace(" (process tree RSS)", "") })),
  );
const sr = pick("search.p50", "search.p95", "edit.all", "restart.ready", "restart.first", "daemon.cold");
if (sr.length) panels("search-latency.svg", "Search, edits and restarts", "Daemon answers over the socket, the same client for both sides", sr.map((r) => ({ ...r, short: { "search.p50": "Search p50", "search.p95": "Search p95", "edit.all": "100-file edit to searchable", "restart.ready": "Restart until ready", "restart.first": "First search after restart", "daemon.cold": "Start on an empty home" }[r.key] })));

// Idle and the live 24 h runs.
const idlePanels = [];
if (Object.keys(idleSeries).length) {
  const mean = (side, f) => {
    const homes = Object.values(idleSeries).filter((s) => s.side === side);
    return homes[0]?.pts.map((p, k) => ({ x: p.t / 60, y: med(homes.map((h) => f(h.pts, k))) })) ?? [];
  };
  const cpuAt = (pts, k) => (k ? (100 * (pts[k].cpuS - pts[k - 1].cpuS)) / (pts[k].t - pts[k - 1].t) : NaN);
  idlePanels.push({ title: "Memory, MB (median of 3 homes)", series: SIDES.map((s) => ({ cls: s, name: s, pts: mean(s, (pts, k) => pts[k]?.rssMB) })) });
  idlePanels.push({ title: "CPU, % of 1 core per 10 s (median of 3 homes)", series: SIDES.map((s) => ({ cls: s, name: s, pts: mean(s, cpuAt) })) });
  lines("idle.svg", "Idle daemon with 3 projects watched", `${idleStart?.minutes ?? 30} minutes after a 60 s settle; 3 homes per side ran at the same time`, idlePanels, [["node", "Node"], ["rust", "Rust"]], "minutes");
}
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
for (const f of fs.readdirSync(CHARTS)) if (f.endsWith(".svg") && !written.has(f)) fs.rmSync(path.join(CHARTS, f));
console.log(md.join("\n"));
if (live) for (const k of ["rust-a", "rust-b", "node"]) console.log(`live ${k}: ${live[k].samples} samples over ${live[k].hours.toFixed(1)} h, ${live[k].builds.join(", ")}, ${live[k].restarts} restarts; cgroup RSS median ${fmt(live[k].rssMB.median)} MB (max ${fmt(live[k].rssMB.max)}); CPU median ${live[k].cpuCores?.median?.toFixed(2)} cores; probe median ${fmt(live[k].probeMs?.median)} ms`);
