// Compares Node's and gmaxd's replays of the same file states.
// 1. Each state's line: outcome, chunks, reused, kept, moved, written, patched,
//    inserted, index and table version must be equal.
// 2. Each state's rows (from dump.ts) must be equal in every column but id.
//    An id is random, so each side's id is replaced by the step it first
//    appeared in: a row kept or moved keeps the step it was written at, a row
//    written anew takes the current step, and both sides must agree.
// 3. The final line (dump.ts --all): every row, the schema and the indexes.
// usage: node compare.mjs <node-replay.jsonl> <rust-replay.jsonl> <node-dump.jsonl> <rust-dump.jsonl>
import { readFileSync } from "node:fs";

const jsonl = (p) => readFileSync(p, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
const [nodeSteps, rustSteps, nodeDump, rustDump] = process.argv.slice(2).map(jsonl);
const FIELDS = ["outcome", "chunks", "reused", "kept", "moved", "written", "patched", "inserted", "index", "version"];
const diffs = [];
const totals = { states: 0, writes: 0, deletes: 0, unchanged: 0, chunks: 0, reused: 0, kept: 0, moved: 0, written: 0, patchedStates: 0 };

if (nodeSteps.length !== rustSteps.length) diffs.push(`replay lines: node ${nodeSteps.length}, rust ${rustSteps.length}`);
for (let i = 0; i < Math.min(nodeSteps.length, rustSteps.length); i++) {
  const a = nodeSteps[i];
  const b = rustSteps[i];
  if (a.step !== b.step || a.path !== b.path) diffs.push(`line ${i}: step/path ${a.step} ${a.path} vs ${b.step} ${b.path}`);
  for (const f of FIELDS)
    if (JSON.stringify(a[f] ?? null) !== JSON.stringify(b[f] ?? null))
      diffs.push(`step ${a.step} ${f}: node ${JSON.stringify(a[f])}, rust ${JSON.stringify(b[f])}`);
  totals.states++;
  if (a.outcome === "write") totals.writes++;
  if (a.outcome === "delete") totals.deletes++;
  if (a.outcome === "unchanged") totals.unchanged++;
  for (const k of ["chunks", "reused", "kept", "moved", "written"]) totals[k] += a[k] ?? 0;
  if (a.patched) totals.patchedStates++;
}

function lineage() {
  const born = new Map();
  return (rows, step) =>
    rows.map(({ id, ...rest }) => {
      if (!born.has(id)) born.set(id, step);
      return { ...rest, born: born.get(id) };
    });
}
const nodeIds = lineage();
const rustIds = lineage();
let rowsCompared = 0;
const byStep = (dump) => new Map(dump.filter((d) => d.step !== "final").map((d) => [d.step, d]));
const nd = byStep(nodeDump);
const rd = byStep(rustDump);
if (nd.size !== rd.size) diffs.push(`dumped states: node ${nd.size}, rust ${rd.size}`);
for (const [step, a] of nd) {
  const b = rd.get(step);
  if (!b) {
    diffs.push(`step ${step}: no rust dump`);
    continue;
  }
  const ra = nodeIds(a.rows, step);
  const rb = rustIds(b.rows, step);
  if (ra.length !== rb.length) diffs.push(`step ${step}: rows node ${ra.length}, rust ${rb.length}`);
  for (let i = 0; i < Math.min(ra.length, rb.length); i++) {
    rowsCompared++;
    const keys = new Set([...Object.keys(ra[i]), ...Object.keys(rb[i])]);
    for (const k of keys)
      if (JSON.stringify(ra[i][k] ?? null) !== JSON.stringify(rb[i][k] ?? null))
        diffs.push(`step ${step} row ${i} ${k}: node ${JSON.stringify(ra[i][k])?.slice(0, 120)}, rust ${JSON.stringify(rb[i][k])?.slice(0, 120)}`);
  }
}

const nf = nodeDump.find((d) => d.step === "final");
const rf = rustDump.find((d) => d.step === "final");
let finalRows = 0;
if (nf && rf) {
  for (const k of ["version", "schema", "indices"])
    if (JSON.stringify(nf[k]) !== JSON.stringify(rf[k])) diffs.push(`final ${k}: node ${JSON.stringify(nf[k])}, rust ${JSON.stringify(rf[k])}`);
  const strip = (rows) => rows.map(({ id, ...rest }) => JSON.stringify(rest));
  const a = strip(nf.rows);
  const b = strip(rf.rows);
  finalRows = a.length;
  if (a.length !== b.length) diffs.push(`final rows: node ${a.length}, rust ${b.length}`);
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) diffs.push(`final row ${i} differs`);
  // Ids present before the replay (the base store's rows) must be the same ids on both sides.
  const bornBefore = (rows, seen) => rows.filter((r) => !seen.has(r.id)).map((r) => r.id).sort();
  const nodeSeen = new Set(nodeDump.flatMap((d) => (d.step === "final" ? [] : d.rows.map((r) => r.id))));
  const rustSeen = new Set(rustDump.flatMap((d) => (d.step === "final" ? [] : d.rows.map((r) => r.id))));
  const baseA = bornBefore(nf.rows, nodeSeen);
  const baseB = bornBefore(rf.rows, rustSeen);
  if (JSON.stringify(baseA) !== JSON.stringify(baseB)) diffs.push(`base rows' ids differ (${baseA.length} vs ${baseB.length})`);
} else diffs.push("no final dump on one side");

console.log(JSON.stringify({ totals, rowsCompared, finalRows, differences: diffs.length }));
for (const d of diffs.slice(0, 200)) console.log(d);
process.exit(diffs.length ? 1 : 0);
