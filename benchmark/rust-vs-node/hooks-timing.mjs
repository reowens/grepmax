#!/usr/bin/env node
// Time the fixed hook scenarios and compare their outputs on the same inputs.
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { TIMING } from "../../crates/gmaxd/check/cli/hooks/cases.mjs";
import { REPO, append, context, loadGate, parseArgs, sha } from "./lib.mjs";

const args = parseArgs(process.argv.slice(2));
const runs = Number(args.timing ?? 15);
if (!args.out || !args.rust || !process.env.GMAX_TS_REFERENCE || !Number.isSafeInteger(runs) || runs < 1)
  throw new Error("Set GMAX_TS_REFERENCE and pass --out <new dir> --rust <payload/bin/gmaxd> [--timing 15]");
const gate = await loadGate(Number(args["gate-cap"] ?? 600) * 1000);
if (!gate.gatePassed) throw new Error("Hook block exceeded load limit");
const binary = fs.realpathSync(args.rust);
const out = path.resolve(args.out);
const cases = out + ".timing-cases.json";
fs.writeFileSync(cases, JSON.stringify(TIMING.map(([, name]) => JSON.stringify(["hooks", name, 1]))), { flag: "wx" });
const r = spawnSync(process.execPath, [
  path.join(REPO, "crates/gmaxd/check/cli/hooks/hooks.mjs"),
  "--reference", process.env.GMAX_TS_REFERENCE,
  "--payload", path.dirname(path.dirname(binary)), "--rust", binary, "--out", out,
  "--case-ids", cases, "--timing", String(runs),
], { cwd: REPO, encoding: "utf8", timeout: 15 * 60_000 });
if (r.status !== 0) throw r.error ?? new Error(`Hook comparison failed: ${r.stdout}\n${r.stderr}`);
const rows = [];
let inTable = false;
for (const line of r.stdout.split("\n")) {
  if (line.startsWith("hook ")) { inTable = true; continue; }
  if (!inTable) continue;
  const m = line.match(/^(.+?)\s+([\d.]+)\s+([\d.]+)\s{3}(.*)$/);
  if (m) rows.push({ hook: m[1].trim(), nodeMs: Number(m[2]), rustMs: Number(m[3]), case: m[4].trim() });
}
if (rows.length !== TIMING.length || TIMING.some(([hook, name], i) => rows[i].hook !== hook ||
    rows[i].case !== name || !(rows[i].nodeMs > 0 && rows[i].rustMs > 0)))
  throw new Error("Incomplete timing table");
append("hooks.jsonl", { run: Number(args.run ?? 1), runs, gate, exit: r.status, gmaxd: sha(binary), rows, ctx: await context() });
for (const x of rows) console.log(x.hook.padEnd(22), x.nodeMs, x.rustMs);
