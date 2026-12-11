// Writes the op script both sides apply (`gmaxd meta apply` and
// `node-meta.ts apply`) to identical copies of a cache: new entries in every
// shape Node writes, number and string length boundaries, keys on both
// ordered-binary paths (under and over 64 UTF-16 units, control characters),
// Markdown puts with and without replaced rows, stamps of stored entries,
// deletes, a prefix delete, a refresh commit and a batch.
// usage: node ops.mjs <dump.jsonl of the starting cache> <out ops.jsonl>
import { readFileSync, writeFileSync } from "node:fs";

const [dumpFile, out] = process.argv.slice(2);
const stored = readFileSync(dumpFile, "utf8")
  .split("\n")
  .filter(Boolean)
  .map((l) => JSON.parse(l))
  .filter((r) => typeof r.key === "string" && r.value.object);

const num = (hex) => Buffer.from(hex, "hex").readDoubleBE(0);
const plain = (fields) =>
  fields.map(([k, v]) => [k, v.t === "number" ? num(v.v) : v.t === "undefined" ? { undefined: true } : v.t === "null" ? null : v.v]);

const ops = [];
const H = (n, c = "a") => c.repeat(n);
const gen = "0123456789abcdef0123456789abcdef/chunker-7";
const fresh = (hash, mtimeMs, size, hasVectors, generation) => {
  const e = [
    ["hash", hash],
    ["mtimeMs", mtimeMs],
    ["size", size],
    ["hashVersion", 1],
    ["hasVectors", hasVectors],
  ];
  if (generation !== null) e.push(["generation", generation]);
  return e;
};

// Sizes and mtimes across msgpackr's number forms.
const sizes = [0, 1, 31, 32, 63, 64, 127, 128, 255, 256, 65535, 65536, 2 ** 31, 2 ** 32 - 1, 2 ** 32, 2 ** 53];
sizes.forEach((s, i) => ops.push({ op: "put", path: `/check/sizes/f${i}.ts`, entry: fresh(H(64, "b"), 1733712345678.123, s, i % 2 === 0, gen), rowsUpdated: true }));
const mtimes = [0, 1, 1000, 1733712345678, 1733712345678.5, -1, -33, -40000, -(2 ** 31), -(2 ** 31) - 1, 0.1, 2 ** 32 + 0.5];
mtimes.forEach((m, i) => ops.push({ op: "put", path: `/check/mtimes/f${i}.ts`, entry: fresh(H(64, "c"), m, 10, true, gen), rowsUpdated: false }));
// String lengths around msgpack's string headers, ASCII and multi-byte.
// Every value stays under lmdb-js's 1,000-byte compression threshold.
for (const n of [0, 31, 32, 255, 256, 400]) {
  ops.push({ op: "put", path: `/check/strings/a${n}.ts`, entry: fresh(H(n, "d"), 1.5, 3, true, gen) });
}
for (const n of [0, 15, 16, 127, 128, 200]) {
  ops.push({ op: "put", path: `/check/strings/u${n}.ts`, entry: fresh(H(n, "é"), 1.5, 3, true, H(Math.min(n, 60), "€")) });
}
// Undefined, null and missing fields, and field orders spreads produce.
ops.push({ op: "put", path: "/check/shapes/undef-gen.ts", entry: [...fresh(H(64), 1.5, 3, true, null), ["generation", { undefined: true }]] });
ops.push({ op: "put", path: "/check/shapes/no-gen.ts", entry: fresh(H(64), 1.5, 3, false, null) });
ops.push({ op: "put", path: "/check/shapes/legacy.ts", entry: [["hash", H(64)], ["mtimeMs", 1.5], ["size", 3]] });
ops.push({ op: "put", path: "/check/shapes/null.ts", entry: [["hash", H(64)], ["mtimeMs", 1.5], ["size", 3], ["hashVersion", null], ["hasVectors", true]] });
ops.push({ op: "put", path: "/check/shapes/reordered.ts", entry: [["hash", H(64)], ["mtimeMs", 1.5], ["size", 3], ["hasVectors", true], ["hashVersion", 1]] });
// Keys: short and long, control characters on each path, non-ASCII, astral.
const long = "/check/keys/" + "x".repeat(80);
for (const p of [
  "/check/keys/short.ts",
  long + ".ts",
  "/check/keys/\x01ctl.ts",
  long + "/\x01ctl.ts",
  "/check/keys/\x04four.ts",
  "\x01/check/keys/leading.ts",
  "/check/keys/café.ts",
  "/check/keys/😀.ts",
  "/check/keys/" + "é".repeat(40) + ".ts",
  "/check/keys/" + "y".repeat(1900),
]) {
  ops.push({ op: "put", path: p, entry: fresh(H(64, "e"), 1733712345678.25, 9, true, gen) });
}
// Markdown: replaced rows mark indexed; a stamp keeps what is stored; a new
// file stamped without rows has none.
ops.push({ op: "put", path: "/check/md/a.md", entry: fresh(H(64), 1.5, 3, true, gen), rowsUpdated: true });
ops.push({ op: "put", path: "/check/md/a.md", entry: fresh(H(64), 2.5, 3, true, gen), rowsUpdated: false });
ops.push({ op: "put", path: "/check/md/b.MD", entry: fresh(H(64), 1.5, 3, true, null), rowsUpdated: false });
ops.push({ op: "put", path: "/check/md/c.mdx", entry: fresh(H(64, "f"), 1.5, 3, true, gen), rowsUpdated: false });
ops.push({ op: "put", path: "/check/md/d.md", entry: [...fresh(H(64), 1.5, 3, true, gen), ["docStatusRefresh", "pending"]], rowsUpdated: false });
ops.push({ op: "commitDocStatusRefresh", root: "/check/md", files: [["/check/md/a.md", H(64)], ["/check/md/b.MD", H(64)], ["/check/md/c.mdx", H(64)], ["/check/md/missing.md", H(64)]] });
ops.push({ op: "commitDocStatusRefresh", root: "/check/md", files: [["/check/md/c.mdx", H(64, "f")]] });
// Stored entries: stamped as the catch-up does ({ ...cached, mtimeMs }),
// rewritten with a generation, Markdown ones with and without replaced rows.
const picks = stored.filter((_, i) => i % 997 === 0).slice(0, 40);
picks.forEach((r, i) => {
  const e = plain(r.value.object);
  if (i % 4 === 0) ops.push({ op: "put", path: r.key, entry: e.map(([k, v]) => [k, k === "mtimeMs" ? v + 1000.25 : v]) });
  else if (i % 4 === 1) ops.push({ op: "put", path: r.key, entry: [...e.filter(([k]) => k !== "docStatusRefresh"), ["generation", gen]], rowsUpdated: true });
  else if (i % 4 === 2) ops.push({ op: "put", path: r.key, entry: e, rowsUpdated: false });
  else ops.push({ op: "delete", path: r.key });
});
const md = stored.filter((r) => /\.mdx?$/i.test(r.key)).slice(0, 6);
md.forEach((r, i) => ops.push({ op: "put", path: r.key, entry: plain(r.value.object).filter(([k]) => k !== "docStatusRefresh"), rowsUpdated: i % 2 === 0 }));
ops.push({ op: "delete", path: "/check/never-there.ts" });
// A prefix delete over stored entries: the folder of the 100th entry.
if (stored.length > 100) ops.push({ op: "deletePrefix", prefix: stored[100].key.slice(0, stored[100].key.lastIndexOf("/") + 1) });
ops.push({ op: "deletePrefix", prefix: "/check/strings/" });
ops.push({
  op: "batch",
  puts: [
    ["/check/batch/1.ts", fresh(H(64, "1"), 1.5, 1, true, gen), true],
    ["/check/batch/2.md", fresh(H(64, "2"), 1.5, 2, true, gen), true],
    ["/check/batch/2.md", fresh(H(64, "2"), 3.5, 2, true, gen), false],
  ],
  deletes: ["/check/sizes/f0.ts", "/check/batch/1.ts"],
});
// Prefix deletes over long keys holding a byte 0 to 4, which MetaCache
// escapes so they read back as written.
ops.push({ op: "deletePrefix", prefix: "/check/keys/" });
ops.push({ op: "put", path: "/check/k4/" + "z".repeat(70) + "\x04b.ts", entry: fresh(H(64, "4"), 1.5, 4, true, gen) });
ops.push({ op: "put", path: "/check/k4/plain.ts", entry: fresh(H(64, "4"), 1.5, 4, true, gen) });
ops.push({ op: "deletePrefix", prefix: "/check/k4/" });
// Keys an older gmax wrote unescaped for long paths, when the starting
// cache holds them: a put or delete of the path drops the old key, a
// prefix delete passes over the one that reads as an array, and a path
// with a 4 before a 0 to 4 leaves another path's key alone.
const legacy = "/check/legacy/" + "l".repeat(70);
ops.push({ op: "deletePrefix", prefix: "/check/legacy/" });
ops.push({ op: "put", path: legacy + "\x01put.ts", entry: fresh(H(64, "5"), 1.5, 5, true, gen) });
ops.push({ op: "delete", path: legacy + "\x04delete.ts" });
ops.push({ op: "delete", path: legacy + "\x04\x01kept.ts" });
ops.push({ op: "commitDocStatusRefresh", root: legacy + "\x02", files: [[legacy + "\x01put.ts", H(64, "5")]] });
writeFileSync(out, ops.map((o) => JSON.stringify(o)).join("\n") + "\n");
console.log(JSON.stringify({ ops: ops.length, stored: stored.length }));
