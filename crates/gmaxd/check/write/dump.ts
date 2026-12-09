// Reads a replayed store back, the same reader for Node's and gmaxd's copies.
// For each line a replay printed, checks out that line's table version and
// prints the rows of its path, sorted by chunk_index, start_line, content
// and id; with --all, 1 more line holds every row of the last version and the
// table's schema. Every column is printed; the embedding columns as the
// SHA-256 of their exact bytes (vector and pooled_colbert_48d as float32,
// doc_token_ids as int32, colbert as stored) with their lengths.
// usage: tsx dump.ts <store dir> <replay.jsonl> <out.jsonl> [--all]
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import * as lancedb from "@lancedb/lancedb";

const sha = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");

function bytesOf(v: unknown, kind: "f32" | "i32" | "u8"): { len: number; sha: string } | null {
  if (v == null) return null;
  const arr =
    typeof (v as { toArray?: unknown }).toArray === "function" && !ArrayBuffer.isView(v)
      ? (v as { toArray(): unknown }).toArray()
      : v;
  const typed =
    kind === "f32"
      ? Float32Array.from(arr as ArrayLike<number>)
      : kind === "i32"
        ? Int32Array.from(arr as ArrayLike<number>)
        : Uint8Array.from(arr as ArrayLike<number>);
  return { len: typed.length, sha: sha(new Uint8Array(typed.buffer, typed.byteOffset, typed.byteLength)) };
}

const list = (v: unknown) => (v == null ? null : Array.from(v as Iterable<unknown>, (x) => (x == null ? null : String(x))));

function plain(row: Record<string, unknown>) {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(row)) {
    if (k === "vector" || k === "pooled_colbert_48d") out[k] = bytesOf(v, "f32");
    else if (k === "doc_token_ids") out[k] = bytesOf(v, "i32");
    else if (k === "colbert") out[k] = bytesOf(v, "u8");
    else if (v != null && typeof v === "object" && !(typeof v === "string")) out[k] = list(v);
    else if (typeof v === "bigint") out[k] = Number(v);
    else out[k] = v;
  }
  return out;
}

const order = (a: Record<string, unknown>, b: Record<string, unknown>) =>
  String(a.path).localeCompare(String(b.path)) ||
  Number(a.chunk_index ?? -1) - Number(b.chunk_index ?? -1) ||
  Number(a.start_line) - Number(b.start_line) ||
  String(a.content).localeCompare(String(b.content)) ||
  String(a.id).localeCompare(String(b.id));

const esc = (s: string) => s.replace(/'/g, "''");

async function main() {
  const [store, replayFile, out] = process.argv.slice(2).filter((a) => !a.startsWith("--"));
  const all = process.argv.includes("--all");
  const conn = await lancedb.connect(store);
  const table = await conn.openTable("chunks");
  const latest = await table.version();
  const lines: string[] = [];
  for (const line of readFileSync(replayFile, "utf8").split("\n").filter(Boolean)) {
    const step = JSON.parse(line);
    if (step.version == null) continue;
    await table.checkout(step.version);
    const rows = (await table.query().where(`path = '${esc(step.path)}'`).toArray()).map(plain).sort(order);
    lines.push(JSON.stringify({ step: step.step, path: step.path, version: step.version, rows }));
  }
  if (all) {
    await table.checkout(latest);
    const rows = (await table.query().toArray()).map(plain).sort(order);
    const schema = (await table.schema()).fields.map((f) => ({
      name: f.name,
      type: String(f.type),
      nullable: f.nullable,
      children: (f.type as { children?: { name: string; type: unknown; nullable: boolean }[] }).children?.map((c) => ({
        name: c.name,
        type: String(c.type),
        nullable: c.nullable,
      })),
    }));
    const indices = (await table.listIndices()).map((i) => ({ name: i.name, type: i.indexType, columns: i.columns }));
    lines.push(JSON.stringify({ step: "final", version: latest, schema, indices, rows }));
  }
  writeFileSync(out, `${lines.join("\n")}\n`);
  console.log(`${lines.length} lines from ${store} (latest version ${latest})`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
