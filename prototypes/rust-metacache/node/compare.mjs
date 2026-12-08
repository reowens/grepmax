// Opens a copy of meta.lmdb read-only with the `lmdb` npm package, the way
// MetaCache does (compression: true, default msgpackr encoding), and compares
// every entry field by field with the Rust reader's JSONL output.
//
//   node compare.mjs <meta.lmdb copy> <rust.jsonl> [mismatches.jsonl]
//
// Numbers compare as float64 bit patterns; strings and booleans exactly.
import fs from "node:fs";
import readline from "node:readline";
import { open } from "lmdb";

const [lmdbPath, rustPath, mismatchPath] = process.argv.slice(2);
if (!lmdbPath || !rustPath) {
  console.error("usage: node compare.mjs <meta.lmdb> <rust.jsonl> [mismatches.jsonl]");
  process.exit(2);
}

const bits = new DataView(new ArrayBuffer(8));
const numHex = (n) => {
  bits.setFloat64(0, n);
  return bits.getBigUint64(0).toString(16).padStart(16, "0");
};

function canon(v) {
  if (v === null || v === undefined) return { nil: true };
  if (typeof v === "boolean") return { bool: v };
  if (typeof v === "number") return { num: numHex(v) };
  if (typeof v === "string") return { str: v };
  if (Array.isArray(v)) return { array: v.map(canon) };
  if (v instanceof Map) return { map: [...v].map(([k, x]) => [k, canon(x)]) };
  if (v instanceof Uint8Array) return { bin: Buffer.from(v).toString("hex") };
  return { map: Object.entries(v).map(([k, x]) => [k, canon(x)]) };
}

// Field-by-field difference of two canonical values; [] when equal.
function diff(node, rust, at = "") {
  const out = [];
  const kind = (c) => Object.keys(c).find((k) => k !== "wire");
  const nk = kind(node);
  const rk = kind(rust);
  if (nk !== rk) return [{ at, node, rust, why: "type" }];
  if (nk === "map") {
    const nm = new Map(node.map);
    const rm = new Map(rust.map);
    for (const k of new Set([...nm.keys(), ...rm.keys()])) {
      if (!nm.has(k) || !rm.has(k))
        out.push({ at: `${at}.${k}`, node: nm.get(k), rust: rm.get(k), why: "missing" });
      else out.push(...diff(nm.get(k), rm.get(k), `${at}.${k}`));
    }
    const no = node.map.map(([k]) => k).join(",");
    const ro = rust.map.map(([k]) => k).join(",");
    if (out.length === 0 && no !== ro) out.push({ at, node: no, rust: ro, why: "field order" });
    return out;
  }
  if (nk === "array") {
    if (node.array.length !== rust.array.length) return [{ at, why: "length" }];
    node.array.forEach((x, i) => out.push(...diff(x, rust.array[i], `${at}[${i}]`)));
    return out;
  }
  if (node[nk] !== rust[nk]) out.push({ at, node: node[nk], rust: rust[nk], why: "value" });
  return out;
}

const t0 = performance.now();
const db = open({ path: lmdbPath, compression: true, readOnly: true });
const raw = open({ path: lmdbPath, readOnly: true, encoding: "binary", keyEncoding: "binary" });
const node = new Map();
const rawKeys = [...raw.getKeys()].map((k) => Buffer.from(k).toString("hex"));
let i = 0;
for (const { key, value } of db.getRange()) {
  node.set(rawKeys[i++], { key, value: canon(value) });
}
const nodeMs = performance.now() - t0;

const result = {
  nodeEntries: node.size,
  rustEntries: 0,
  matched: 0,
  mismatched: 0,
  onlyInNode: 0,
  onlyInRust: 0,
  fieldsCompared: 0,
  nodeReadMs: Math.round(nodeMs),
};
const mismatches = [];
const seen = new Set();
const rl = readline.createInterface({ input: fs.createReadStream(rustPath) });
for await (const line of rl) {
  if (!line) continue;
  const r = JSON.parse(line);
  result.rustEntries++;
  seen.add(r.keyHex);
  const n = node.get(r.keyHex);
  if (!n) {
    result.onlyInRust++;
    mismatches.push({ keyHex: r.keyHex, why: "only in rust" });
    continue;
  }
  const d = [];
  if (JSON.stringify(n.key) !== JSON.stringify(r.key))
    d.push({ at: "key", node: n.key, rust: r.key, why: "key" });
  d.push(...diff(n.value, r.value));
  result.fieldsCompared += n.value.map ? n.value.map.length : 1;
  if (d.length) {
    result.mismatched++;
    mismatches.push({ keyHex: r.keyHex, diffs: d });
  } else result.matched++;
}
for (const k of node.keys())
  if (!seen.has(k)) {
    result.onlyInNode++;
    mismatches.push({ keyHex: k, why: "only in node" });
  }
if (mismatchPath)
  fs.writeFileSync(mismatchPath, mismatches.map((m) => JSON.stringify(m)).join("\n"));
console.log(JSON.stringify(result, null, 2));
await db.close();
await raw.close();
process.exit(mismatches.length ? 1 : 0);
