// Compares 2 JSON-lines files of per-file rows (Node's, from chunk-rows.ts,
// and gmaxd's, from `gmaxd chunk`) field by field.
// usage: node compare-rows.mjs <node.jsonl> <rust.jsonl>
import { readFileSync } from "node:fs";
import { extname } from "node:path";
import { isDeepStrictEqual } from "node:util";

const read = (p) =>
  new Map(
    readFileSync(p, "utf8")
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l))
      .map((v) => [v.path, v]),
  );
const [nodeFile, rustFile] = process.argv.slice(2);
const node = read(nodeFile);
const rust = read(rustFile);
const byExt = new Map();
let pass = 0;
let rows = 0;
const failures = [];
for (const [path, n] of node) {
  const r = rust.get(path);
  const ext = extname(path).toLowerCase() || path.split("/").pop().toLowerCase();
  const e = byExt.get(ext) ?? { files: 0, pass: 0, rows: 0 };
  byExt.set(ext, e);
  e.files++;
  const diffs = [];
  if (!r) diffs.push("missing from gmaxd");
  else {
    for (const k of ["hash", "skipped"])
      if (n[k] !== r[k]) diffs.push(`${k}: node ${n[k]} gmaxd ${r[k]}`);
    const nr = n.rows ?? [];
    const rr = r.rows ?? [];
    if (nr.length !== rr.length)
      diffs.push(`rows: node ${nr.length} gmaxd ${rr.length}`);
    for (let i = 0; i < Math.min(nr.length, rr.length); i++) {
      const keys = new Set([...Object.keys(nr[i]), ...Object.keys(rr[i])]);
      for (const k of keys)
        if (!isDeepStrictEqual(nr[i][k], rr[i][k]))
          diffs.push(
            `row ${i} ${k}: node ${JSON.stringify(nr[i][k])?.slice(0, 200)} gmaxd ${JSON.stringify(rr[i][k])?.slice(0, 200)}`,
          );
    }
    e.rows += nr.length;
    rows += nr.length;
  }
  if (diffs.length === 0) {
    pass++;
    e.pass++;
  } else failures.push({ path, diffs: diffs.slice(0, 10), count: diffs.length });
}
for (const path of rust.keys())
  if (!node.has(path)) failures.push({ path, diffs: ["missing from node"] });
console.log(
  `${pass}/${node.size} files equal in every field (${rows} rows compared)`,
);
for (const [ext, e] of [...byExt].sort())
  console.log(`  ${ext}: ${e.pass}/${e.files} files, ${e.rows} rows`);
for (const f of failures) {
  console.log(`FAIL ${f.path} (${f.count ?? 1} differences)`);
  for (const d of f.diffs) console.log(`  ${d}`);
}
process.exit(failures.length ? 1 : 0);
