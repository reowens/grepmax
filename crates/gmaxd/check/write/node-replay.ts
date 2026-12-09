// Node's side of the R6-2d1 replay: applies each file state to a store copy
// the way ProjectBatchProcessor writes a live file, with gmax's own code:
// VectorDB.getStoredRows, WorkerOrchestrator.processFile (CPU embedding),
// applyReusedEmbeddings, keepStoredRows and writeRows into VectorDB. The
// MetaCache entry the processor reads (hash, size, has vectors) is held in
// memory. Each state's bytes are written to its path first, since processFile
// reads the file. Prints 1 JSON line per state, the shape `gmaxd replay` prints.
// --id-index runs the index owner's ensurePathIndex and ensureIdIndex after every state.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> tsx node-replay.ts <states.jsonl> <root> <store dir> [--id-index]
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

// config.ts reads HOME and GMAX_HOME when it loads, so gmax loads after this.
if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-replay: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const live = path.join(os.userInfo().homedir, ".gmax");
if (
  path.resolve(process.env.GMAX_HOME) === live ||
  path.resolve(process.env.HOME) === os.userInfo().homedir
) {
  process.stderr.write("node-replay: HOME or GMAX_HOME is the live one\n");
  process.exit(2);
}

const src = "../../../../src/lib";

async function main() {
  const args = process.argv.slice(2);
  const idIndex = args.includes("--id-index");
  const [statesFile, rootArg, store] = args.filter((a) => !a.startsWith("--"));
  if (!statesFile || !rootArg || !store) {
    process.stderr.write("usage: node-replay.ts <states.jsonl> <root> <store dir> [--id-index]\n");
    process.exit(2);
  }
  const root = path.resolve(rootArg);
  const lancedb = await import("@lancedb/lancedb");
  const { CONFIG } = await import("../../../../src/config");
  const { VectorDB } = await import(`${src}/store/vector-db`);
  const { WorkerOrchestrator } = await import(`${src}/workers/orchestrator`);
  const { resolveEmbeddingGeneration } = await import(`${src}/index/embedding-generation`);
  const { applyReusedEmbeddings } = await import(`${src}/index/batch-processor`);
  const { keepStoredRows, writeRows } = await import(`${src}/index/kept-rows`);
  const { computeContentHash } = await import(`${src}/utils/file-utils`);

  const db = new VectorDB(store, CONFIG.VECTOR_DIM);
  // The index owner's check (schedulePathIndexCheck: path_idx, then id_idx),
  // run after each state rather than in the background after a write, so
  // both replays build the same indexes at the same points.
  const ownerIndexes = async () => {
    (db as unknown as { indexOwner: boolean }).indexOwner = true;
    try {
      return [await db.ensurePathIndex(), await db.ensureIdIndex()];
    } finally {
      (db as unknown as { indexOwner: boolean }).indexOwner = false;
    }
  };
  let lastPatch: boolean | null = null;
  const patch = db.patchRowPositions.bind(db);
  db.patchRowPositions = async (p: Parameters<typeof patch>[0]) => {
    lastPatch = await patch(p);
    return lastPatch;
  };
  const orchestrator = new WorkerOrchestrator(resolveEmbeddingGeneration({ modelTier: "small" }), "cpu");
  const conn = await lancedb.connect(store);
  const version = async () => {
    try {
      const t = await conn.openTable("chunks");
      try {
        return await t.version();
      } finally {
        t.close();
      }
    } catch {
      return null;
    }
  };

  const meta = new Map<string, { hash: string; size: number; hasVectors: boolean }>();
  const lines = fs.readFileSync(statesFile, "utf8").split("\n").filter(Boolean);
  for (const [n, line] of lines.entries()) {
    const state = JSON.parse(line);
    const p: string = state.path;
    const buf = Buffer.from(state.bytes, "base64");
    const started = Date.now();
    lastPatch = null;
    let out: Record<string, unknown>;
    const hash = computeContentHash(buf, p);
    const cached = meta.get(p);
    if (cached && cached.size === buf.length && cached.hash === hash) {
      out = { outcome: "unchanged" };
    } else {
      const stored =
        cached?.hasVectors !== false && cached?.hash
          ? await db.getStoredRows(p).catch((err: unknown) => {
              process.stderr.write(`stored row lookup failed for ${p}: ${err}\n`);
              return undefined;
            })
          : undefined;
      fs.mkdirSync(path.dirname(p), { recursive: true });
      fs.writeFileSync(p, buf);
      const result = await orchestrator.processFile({
        path: p,
        absolutePath: p,
        projectRoot: root,
        ...(stored?.embeddings.size ? { reusableKeys: Array.from(stored.embeddings.keys()) } : {}),
      });
      applyReusedEmbeddings(result, stored?.embeddings);
      const rows = keepStoredRows(result.vectors, result.reused?.map((r: { index: number }) => r.index) ?? [], stored?.rows);
      if (result.shouldDelete) {
        await writeRows(db, { records: [], keptIds: [], patches: [] }, [p]);
        meta.set(p, { hash, size: buf.length, hasVectors: false });
        out = { outcome: "delete" };
      } else {
        const kept = rows.keptIds.length + rows.patches.length;
        const moved = rows.patches.length;
        const written = rows.records.length;
        await writeRows(db, rows, [p]);
        meta.set(p, { hash, size: buf.length, hasVectors: result.vectors.length > 0 });
        out = {
          outcome: "write",
          chunks: result.vectors.length,
          reused: result.reused?.length ?? 0,
          kept,
          moved,
          written,
          patched: lastPatch === true,
          inserted: lastPatch === true ? written : written + moved,
        };
      }
    }
    const index = idIndex ? await ownerIndexes() : null;
    console.log(
      JSON.stringify({
        ...out,
        step: state.step ?? n,
        path: p,
        index,
        version: await version(),
        ms: Date.now() - started,
      }),
    );
  }
  await db.close();
  const usage = process.resourceUsage();
  process.stderr.write(
    `[node replay] usage peak_rss=${usage.maxRSS} kB user_cpu_s=${(usage.userCPUTime / 1e6).toFixed(2)} sys_cpu_s=${(usage.systemCPUTime / 1e6).toFixed(2)}\n`,
  );
  process.exit(0);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
