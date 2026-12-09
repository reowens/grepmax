// Compares the MetaCache entries Node's initialSync and gmaxd index leave,
// every field of every entry, in key order.
// usage: node compare-meta.mjs <node-meta.jsonl> <rust-meta.jsonl>
import { readFileSync } from "node:fs";

const jsonl = (p) => readFileSync(p, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
const [a, b] = process.argv.slice(2).map(jsonl);
const FIELDS = ["path", "hash", "mtimeMs", "size", "hashVersion", "hasVectors", "docStatusRefresh", "generation"];
const diffs = [];
if (a.length !== b.length) diffs.push(`entries: node ${a.length}, rust ${b.length}`);
for (let i = 0; i < Math.max(a.length, b.length); i++) {
  for (const f of FIELDS) {
    const x = JSON.stringify(a[i]?.[f] ?? null);
    const y = JSON.stringify(b[i]?.[f] ?? null);
    if (x !== y) diffs.push(`entry ${i} ${f}: node ${x}, rust ${y}`);
  }
}
console.log(JSON.stringify({ entries: a.length, withVectors: a.filter((e) => e.hasVectors).length, differences: diffs.length }));
for (const d of diffs.slice(0, 100)) console.log(d);
process.exit(diffs.length ? 1 : 0);
