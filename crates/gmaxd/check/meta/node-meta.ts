// Node's side of the R6-2d2b MetaCache checks, beside `gmaxd meta`
// (crates/gmaxd/src/meta/cli.rs). It writes through gmax's own MetaCache
// (src/lib/store/meta-cache.ts) and reads with lmdb 3.5.12 as gmax opens it.
//
//   dump <meta.lmdb> <out.jsonl>        every stored key and value as hex (a binary-encoding open),
//                                       with the value MetaCache's options decode
//   apply <meta.lmdb> <ops.jsonl>       the ops `gmaxd meta apply` takes, each flushed before the next
//   live <meta.lmdb> <paths.json> <ready> <go> <out.jsonl>
//                                       holds MetaCache open, reads paths, signals ready, waits for go,
//                                       reads them again
//   reconcile <cases.jsonl>             reconcileMetaEntry and isMetaEntryCacheCurrent for each case
//
// A decoded value prints as [[name, {"t": type, "v": value}], ...] with
// numbers as the hex of their float64 bits, the form gmaxd meta prints.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> tsx node-meta.ts <mode> ...
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

// config.ts reads HOME and GMAX_HOME when it loads, so gmax loads after this.
if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-meta: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const liveHome = path.join(os.userInfo().homedir, ".gmax");
if (
  path.resolve(process.env.GMAX_HOME) === liveHome ||
  path.resolve(process.env.HOME) === os.userInfo().homedir
) {
  process.stderr.write("node-meta: HOME or GMAX_HOME is the live one\n");
  process.exit(2);
}

const src = "../../../../src/lib";
const hex = (b: Uint8Array) => Buffer.from(b).toString("hex");

function canonValue(v: unknown): unknown {
  if (v === undefined) return { t: "undefined" };
  if (v === null) return { t: "null" };
  if (typeof v === "boolean") return { t: "bool", v };
  if (typeof v === "number") {
    const b = Buffer.alloc(8);
    b.writeDoubleBE(v);
    return { t: "number", v: b.toString("hex") };
  }
  if (typeof v === "string") return { t: "str", v };
  return { t: typeof v, v: String(v) };
}

const canonFields = (o: Record<string, unknown>) => Object.keys(o).map((k) => [k, canonValue(o[k])]);

function canonDecoded(v: unknown): unknown {
  return v !== null && typeof v === "object"
    ? { object: canonFields(v as Record<string, unknown>) }
    : { scalar: canonValue(v) };
}

function entryFrom(pairs: [string, unknown][]): Record<string, unknown> {
  const e: Record<string, unknown> = {};
  for (const [k, v] of pairs) {
    e[k] =
      v !== null && typeof v === "object" && (v as { undefined?: boolean }).undefined === true
        ? undefined
        : v;
  }
  return e;
}

const lines = (file: string) =>
  fs
    .readFileSync(file, "utf8")
    .split("\n")
    .filter((l) => l.trim())
    .map((l) => JSON.parse(l));

async function dump(lmdbPath: string, out: string) {
  const { open } = await import("lmdb");
  const raw = open({ path: lmdbPath, readOnly: true, keyEncoding: "binary", encoding: "binary" });
  const rows: { keyHex: string; valueHex: string }[] = [];
  for (const { key, value } of raw.getRange()) {
    rows.push({ keyHex: hex(key as Uint8Array), valueHex: hex(value as Uint8Array) });
  }
  await raw.close();
  // The same options as MetaCache's constructor, read-only.
  const db = open({ path: lmdbPath, compression: true, cache: true, readOnly: true });
  const decoded: { key: unknown; value: unknown }[] = [];
  for (const { key, value } of db.getRange()) decoded.push({ key, value: canonDecoded(value) });
  await db.close();
  if (decoded.length !== rows.length) throw new Error(`raw ${rows.length} rows, decoded ${decoded.length}`);
  fs.writeFileSync(
    out,
    rows.map((r, i) => JSON.stringify({ keyHex: r.keyHex, key: decoded[i].key, valueHex: r.valueHex, value: decoded[i].value })).join("\n") +
      (rows.length ? "\n" : ""),
  );
  console.log(JSON.stringify({ entries: rows.length }));
}

async function apply(lmdbPath: string, opsFile: string) {
  const { MetaCache } = await import(`${src}/store/meta-cache`);
  const cache = new MetaCache(lmdbPath);
  let n = 0;
  for (const op of lines(opsFile)) {
    if (op.op === "put") cache.put(op.path, entryFrom(op.entry), op.rowsUpdated === true);
    else if (op.op === "delete") cache.delete(op.path);
    else if (op.op === "deletePrefix") {
      // remove.ts and the daemon's project removal.
      for (const key of await cache.getKeysWithPrefix(op.prefix)) cache.delete(key);
    } else if (op.op === "commitDocStatusRefresh") {
      await cache.commitDocStatusRefresh(op.root, new Map(op.files));
    } else if (op.op === "batch") {
      for (const [p, e, rowsUpdated] of op.puts) cache.put(p, entryFrom(e), rowsUpdated === true);
      for (const p of op.deletes ?? []) cache.delete(p);
    } else throw new Error(`unknown op ${op.op}`);
    await cache.flushed();
    n++;
  }
  await cache.close();
  console.log(JSON.stringify({ ops: n }));
}

async function live(lmdbPath: string, pathsFile: string, ready: string, go: string, out: string) {
  const { MetaCache, metaKey } = await import(`${src}/store/meta-cache`);
  const paths: string[] = JSON.parse(fs.readFileSync(pathsFile, "utf8"));
  const cache = new MetaCache(lmdbPath);
  const db = (cache as unknown as { db: { getBinary(k: string): Uint8Array | undefined } }).db;
  const read = () =>
    paths.map((p) => {
      const rawValue = db.getBinary(metaKey(p));
      const entry = cache.get(p);
      return { path: p, raw: rawValue ? hex(rawValue) : null, entry: entry ? canonFields(entry) : null };
    });
  const before = read();
  fs.writeFileSync(ready, "ready");
  const deadline = Date.now() + 120_000;
  while (!fs.existsSync(go)) {
    if (Date.now() > deadline) throw new Error("no go file after 120 s");
    await new Promise((r) => setTimeout(r, 50));
  }
  const after = read();
  fs.writeFileSync(out, before.map((b, i) => JSON.stringify({ before: b, after: after[i] })).join("\n") + "\n");
  await cache.close();
  console.log(JSON.stringify({ paths: paths.length }));
}

async function reconcile(casesFile: string) {
  const { reconcileMetaEntry, isMetaEntryCacheCurrent } = await import(`${src}/index/cache-coherence`);
  const out: string[] = [];
  for (const c of lines(casesFile)) {
    const entry = c.entry === null ? undefined : entryFrom(c.entry);
    const target = typeof c.target === "string" ? c.target : null;
    const r = reconcileMetaEntry(c.path, entry, c.vectorPresent === true, target);
    const result =
      r.action === "stamp"
        ? { action: "stamp", entry: canonFields(r.entry) }
        : r.action === "reprocess"
          ? { action: "reprocess", mustRewriteVectors: r.mustRewriteVectors }
          : { action: "current" };
    out.push(JSON.stringify({ reconcile: result, current: isMetaEntryCacheCurrent(entry, c.path, target) }));
  }
  process.stdout.write(out.join("\n") + "\n");
}

async function main() {
  const [mode, ...a] = process.argv.slice(2);
  if (mode === "dump") return dump(a[0], a[1]);
  if (mode === "apply") return apply(a[0], a[1]);
  if (mode === "live") return live(a[0], a[1], a[2], a[3], a[4]);
  if (mode === "reconcile") return reconcile(a[0]);
  process.stderr.write("usage: node-meta.ts dump|apply|live|reconcile ...\n");
  process.exit(2);
}

main().catch((err) => {
  process.stderr.write(`${err?.stack ?? err}\n`);
  process.exit(1);
});
