// Compares the 2 MetaCaches the watch-run.sh edit script leaves, from
// check/meta/node-meta.ts dump: the same keys in the same order, and every
// decoded field of every value equal (field order included) but mtimeMs,
// which differs between runs made at different times. Each side's mtimeMs
// must instead equal its file's mtime at the end of its run, read from the
// copy of that run's root (cp -a keeps mtimes).
// usage: node compare-watch-meta.mjs <node-lmdb.jsonl> <rust-lmdb.jsonl> <run root> <node root copy> <rust root copy>
import { readFileSync, statSync } from "node:fs";
import * as path from "node:path";

const jsonl = (p) => readFileSync(p, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));
const [nodeFile, rustFile, runRoot, nodeRoot, rustRoot] = process.argv.slice(2);
if (!rustRoot) {
  console.error("usage: node compare-watch-meta.mjs <node-lmdb.jsonl> <rust-lmdb.jsonl> <run root> <node root copy> <rust root copy>");
  process.exit(2);
}
const a = jsonl(nodeFile);
const b = jsonl(rustFile);
const num = (hex) => Buffer.from(hex, "hex").readDoubleBE(0);
const diffs = [];
let mtimesChecked = 0;

function checkMtime(side, copy, entry) {
  const field = entry.value.object?.find(([k]) => k === "mtimeMs");
  if (!field) return diffs.push(`${side} ${entry.key}: no mtimeMs`);
  const rel = path.relative(runRoot, entry.key);
  let mtime;
  try {
    mtime = statSync(path.join(copy, rel)).mtimeMs;
  } catch {
    return diffs.push(`${side} ${rel}: entry for a file not in the run's root`);
  }
  mtimesChecked++;
  if (num(field[1].v) !== mtime) diffs.push(`${side} ${rel}: mtimeMs ${num(field[1].v)}, file ${mtime}`);
}

if (a.length !== b.length) diffs.push(`entries: node ${a.length}, rust ${b.length}`);
for (let i = 0; i < Math.max(a.length, b.length); i++) {
  const x = a[i];
  const y = b[i];
  if (!x || !y || x.keyHex !== y.keyHex) {
    diffs.push(`entry ${i} key: node ${x?.key}, rust ${y?.key}`);
    continue;
  }
  const strip = (e) => JSON.stringify(e.value.object?.filter(([k]) => k !== "mtimeMs") ?? e.value);
  if (strip(x) !== strip(y)) diffs.push(`entry ${i} ${x.key}: node ${strip(x)}, rust ${strip(y)}`);
  const names = (e) => JSON.stringify(e.value.object?.map(([k]) => k));
  if (names(x) !== names(y)) diffs.push(`entry ${i} field order: node ${names(x)}, rust ${names(y)}`);
  if (x.valueHex.length !== y.valueHex.length) diffs.push(`entry ${i} value length: node ${x.valueHex.length / 2}, rust ${y.valueHex.length / 2}`);
  checkMtime("node", nodeRoot, x);
  checkMtime("rust", rustRoot, y);
}
console.log(JSON.stringify({ entries: a.length, mtimesChecked, differences: diffs.length }));
for (const d of diffs.slice(0, 100)) console.log(d);
process.exit(diffs.length ? 1 : 0);
