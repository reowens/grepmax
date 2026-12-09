// Writes a small gmax store from prepared rows and their embedding columns,
// through gmax's own VectorDB.insertBatch and buildMissingFTSIndex, so the same
// chunks can be searched with Node's and gmaxd's vectors. Each row's id is
// derived from its path and chunk index, so 2 stores built from the same rows
// share ids (the searchers' tie order).
// usage: tsx build-store.ts <rows.jsonl> <embeddings.jsonl> <new store dir>
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { CONFIG } from "../../../src/config";
import { VectorDB } from "../../../src/lib/store/vector-db";

const jsonl = (p: string) =>
  readFileSync(p, "utf8")
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l));

function rowId(path: string, chunkIndex: number): string {
  const h = createHash("sha256").update(`${path}#${chunkIndex}`).digest("hex");
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20, 32)}`;
}

async function main() {
  const [rowsFile, embedFile, dir] = process.argv.slice(2);
  const rows = jsonl(rowsFile);
  const embeddings = jsonl(embedFile);
  if (rows.length !== embeddings.length)
    throw new Error(`${rows.length} rows, ${embeddings.length} embeddings`);
  const db = new VectorDB(dir, CONFIG.VECTOR_DIM);
  const records = rows.map((r, i) => {
    const e = embeddings[i];
    return {
      ...r,
      id: rowId(r.path, r.chunk_index),
      complexity: r.complexity ?? undefined,
      vector: e.vector,
      colbert: Buffer.from(Int8Array.from(e.colbert).buffer),
      colbert_scale: e.colbert_scale,
      pooled_colbert_48d: Float32Array.from(e.pooled_colbert_48d),
      doc_token_ids: e.doc_token_ids,
    };
  });
  await db.insertBatch(records);
  // A new store's 1 allowed index build, as the index owner.
  db.markIndexOwner();
  await db.buildMissingFTSIndex();
  await db.close();
  console.log(`${records.length} rows written to ${dir}`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
