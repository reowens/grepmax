#!/usr/bin/env node
// Plugin hook times: runs the hooks harness's timing mode (each hook against
// the harness's fake daemon, spawn to exit, median of 3 warm runs per side)
// with no differential cases, and appends its table to data/hooks.jsonl.
//
//   node benchmark/rust-vs-node/hooks-timing.mjs --rust <gmaxd> --out <scratch dir> --run <n>
import { spawnSync } from "node:child_process";
import * as path from "node:path";
import { REPO, append, context, loadGate, parseArgs, sha } from "./lib.mjs";

const args = parseArgs(process.argv.slice(2));
const gate = await loadGate(Number(args["gate-cap"] ?? 600) * 1000);
const r = spawnSync(process.execPath, [path.join(REPO, "crates/gmaxd/check/cli/hooks/hooks.mjs"), "--rust", args.rust, "--out", args.out, "--only", "__no_case__", "--timing", "3"], { cwd: REPO, encoding: "utf8", timeout: 15 * 60_000 });
const rows = [];
let inTable = false;
for (const line of r.stdout.split("\n")) {
  if (line.startsWith("hook ")) { inTable = true; continue; }
  if (!inTable) continue;
  const m = line.match(/^(.+?)\s+([\d.]+)\s+([\d.]+)\s{3}(.*)$/);
  if (m) rows.push({ hook: m[1].trim(), nodeMs: Number(m[2]), rustMs: Number(m[3]), case: m[4].trim() });
}
append("hooks.jsonl", { run: Number(args.run ?? 1), gate, exit: r.status, gmaxd: sha(args.rust), rows, ctx: await context() });
console.log(`exit ${r.status}; ${rows.length} hooks`);
for (const x of rows) console.log(x.hook.padEnd(22), x.nodeMs, x.rustMs);
if (!rows.length) console.log(r.stdout.slice(-2000), r.stderr.slice(-2000));
