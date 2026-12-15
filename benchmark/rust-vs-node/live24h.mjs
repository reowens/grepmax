#!/usr/bin/env node
// Copies the numeric fields of the live daemon's 24 h records into
// data/live-24h.json, read only. These runs are uncontrolled: the live
// daemon served real sessions, its projects and load changed over the day,
// and the files came from different builds.
//
//   node benchmark/rust-vs-node/live24h.mjs --dir <state dir holding the *-24h.jsonl files>
import * as fs from "node:fs";
import * as path from "node:path";
import { DATA, parseArgs, stats } from "./lib.mjs";

const args = parseArgs(process.argv.slice(2));
if (!args.dir) {
  console.error("usage: live24h.mjs --dir <dir>");
  process.exit(2);
}
const FILES = [
  ["rust-a", "gmaxd-24h.jsonl"],
  ["rust-b", "gmaxd-1ae724d0-24h.jsonl"],
  ["node", "node-24h.jsonl"],
];

const out = {};
for (const [key, name] of FILES) {
  const rows = fs.readFileSync(path.join(args.dir, name), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
  const t0 = rows[0].ts;
  const series = rows.map((r) => ({
    h: (r.ts - t0) / 3_600_000,
    pid: r.pid,
    impl: String(r.impl).replace(/[^\w.-]/g, ""),
    rssMB: r.rssKb / 1024,
    cgroupRssMB: r.cgroupRssKb / 1024,
    procs: r.cgroupProcs,
    cpuS: r.cpuSeconds,
    probeMs: r.probe?.latencyMs ?? null,
    probeOk: r.probe ? r.probe.ok === true : null,
  }));
  // CPU use between consecutive samples of the same process, in cores.
  const cores = [];
  for (let i = 1; i < series.length; i++) {
    const a = series[i - 1], b = series[i];
    if (a.pid !== b.pid || b.cpuS < a.cpuS) continue;
    const dt = (b.h - a.h) * 3600;
    if (dt > 0) cores.push((b.cpuS - a.cpuS) / dt);
  }
  const probes = series.filter((s) => s.probeMs !== null);
  out[key] = {
    file: name,
    samples: series.length,
    hours: series.at(-1).h,
    builds: [...new Set(series.map((s) => s.impl))].filter((b) => b !== "undefined"),
    restarts: new Set(series.map((s) => s.pid)).size - 1,
    rssMB: stats(series.map((s) => s.cgroupRssMB)),
    cpuCores: stats(cores),
    probeMs: stats(probes.map((s) => s.probeMs)),
    probesFailed: probes.filter((s) => !s.probeOk).length,
    series: series.map(({ h, rssMB, cgroupRssMB, procs, probeMs }, i) => ({ h: +h.toFixed(3), rssMB: Math.round(rssMB), cgroupRssMB: Math.round(cgroupRssMB), procs, probeMs, cores: i ? +((series[i].pid === series[i - 1].pid && series[i].cpuS >= series[i - 1].cpuS) ? (series[i].cpuS - series[i - 1].cpuS) / Math.max(1, (series[i].h - series[i - 1].h) * 3600) : NaN).toFixed(3) : null })),
  };
  console.log(key, out[key].samples, "samples", out[key].hours.toFixed(1), "h", out[key].builds.join(","), "rss median", Math.round(out[key].rssMB.median), "MB cores median", out[key].cpuCores?.median?.toFixed(2));
}
fs.mkdirSync(DATA, { recursive: true });
fs.writeFileSync(path.join(DATA, "live-24h.json"), `${JSON.stringify({ readAt: new Date().toISOString(), ...out })}\n`);
