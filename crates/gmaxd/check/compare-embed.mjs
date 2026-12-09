// Compares 2 JSON-lines files of embedding columns (Node's, from
// embed-rows.ts, and gmaxd's, from `gmaxd embed`) line by line.
// usage: node compare-embed.mjs <node.jsonl> <rust.jsonl>
import { readFileSync } from "node:fs";
import { isDeepStrictEqual } from "node:util";

const read = (p) =>
  readFileSync(p, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l));
const [nodeFile, rustFile] = process.argv.slice(2);
const node = read(nodeFile);
const rust = read(rustFile);
if (node.length !== rust.length)
  throw new Error(`${node.length} node lines, ${rust.length} gmaxd lines`);
const maxDiff = (a, b) =>
  a.length !== b.length
    ? Number.POSITIVE_INFINITY
    : a.reduce((m, x, i) => Math.max(m, Math.abs(x - b[i])), 0);
const s = {
  vectorEqual: 0,
  vectorMax: 0,
  colbertEqual: 0,
  colbertMaxStep: 0,
  colbertBytesOff: 0,
  colbertBytes: 0,
  scaleEqual: 0,
  scaleMax: 0,
  pooledEqual: 0,
  pooledMax: 0,
  tokensEqual: 0,
};
const worst = [];
node.forEach((n, i) => {
  const r = rust[i];
  const v = maxDiff(n.vector, r.vector);
  if (v === 0) s.vectorEqual++;
  s.vectorMax = Math.max(s.vectorMax, v);
  const c = maxDiff(n.colbert, r.colbert);
  if (c === 0) s.colbertEqual++;
  s.colbertMaxStep = Math.max(s.colbertMaxStep, c);
  s.colbertBytes += n.colbert.length;
  s.colbertBytesOff += n.colbert.filter((x, j) => x !== r.colbert[j]).length;
  const sc = Math.abs(n.colbert_scale - r.colbert_scale);
  if (sc === 0) s.scaleEqual++;
  s.scaleMax = Math.max(s.scaleMax, sc);
  const p = maxDiff(n.pooled_colbert_48d, r.pooled_colbert_48d);
  if (p === 0) s.pooledEqual++;
  s.pooledMax = Math.max(s.pooledMax, p);
  if (isDeepStrictEqual(n.doc_token_ids, r.doc_token_ids)) s.tokensEqual++;
  if (v || c || sc || p) worst.push({ i, vector: v, colbert: c, scale: sc, pooled: p });
});
const n = node.length;
console.log(`${n} texts`);
console.log(`vector: ${s.vectorEqual}/${n} bit-equal, max abs difference ${s.vectorMax}`);
console.log(
  `colbert: ${s.colbertEqual}/${n} byte-equal, max difference ${s.colbertMaxStep} quantization steps, ${s.colbertBytesOff}/${s.colbertBytes} bytes differ`,
);
console.log(`colbert_scale: ${s.scaleEqual}/${n} equal, max abs difference ${s.scaleMax}`);
console.log(`pooled_colbert_48d: ${s.pooledEqual}/${n} bit-equal, max abs difference ${s.pooledMax}`);
console.log(`doc_token_ids: ${s.tokensEqual}/${n} equal`);
for (const w of worst.slice(0, 20)) console.log(`  differs: ${JSON.stringify(w)}`);
