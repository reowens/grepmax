// Node's side of the R6-2d3 index check: gmax's own initialSync in daemon
// mode (the store and the MetaCache handed in, so no writer lock), with an
// LMDB MetaCache in a scratch folder and WorkerOrchestrator.processFile (CPU
// embedding) in process as the worker pool. Run with GMAX_WORKER_THREADS=1 so
// files go through 1 at a time in walk order and the flush points are fixed.
// Writes the sync result and the generation mark as JSON, and every MetaCache
// entry left as 1 JSON line each in key order.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1 \
//   tsx node-index.ts <root> <store dir> <lmdb path> <result.json> <meta.jsonl>
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-index: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const live = path.join(os.userInfo().homedir, ".gmax");
if (path.resolve(process.env.GMAX_HOME) === live || path.resolve(process.env.HOME) === os.userInfo().homedir) {
  process.stderr.write("node-index: HOME or GMAX_HOME is the live one\n");
  process.exit(2);
}
// GMAX_SECONDARY_STORE=1 keeps installedUserDaemonService from naming
// gmax.service and GMAX_NO_DAEMON=1 starts no daemon. GMAX_NO_AUTOSTART=1 is
// not usable: it quarantines every store write (storeMutationDeniedReason).
if (process.env.GMAX_NO_DAEMON !== "1" || process.env.GMAX_SECONDARY_STORE !== "1" || process.env.GMAX_WORKER_THREADS !== "1") {
  process.stderr.write("node-index: set GMAX_NO_DAEMON=1, GMAX_SECONDARY_STORE=1 and GMAX_WORKER_THREADS=1\n");
  process.exit(2);
}

const src = "../../../../src/lib";

async function main() {
  const [rootArg, store, lmdbPath, resultFile, metaFile] = process.argv.slice(2);
  if (!rootArg || !store || !lmdbPath || !resultFile || !metaFile) {
    process.stderr.write("usage: node-index.ts <root> <store dir> <lmdb path> <result.json> <meta.jsonl>\n");
    process.exit(2);
  }
  const root = path.resolve(rootArg);
  const { CONFIG } = await import("../../../../src/config");
  const { VectorDB } = await import(`${src}/store/vector-db`);
  const { MetaCache } = await import(`${src}/store/meta-cache`);
  const { WorkerOrchestrator } = await import(`${src}/workers/orchestrator`);
  const { resolveEmbeddingGeneration, embeddingGenerationMark } = await import(`${src}/index/embedding-generation`);
  const { initialSync } = await import(`${src}/index/syncer`);

  if (CONFIG.WORKER_THREADS !== 1) throw new Error(`WORKER_THREADS is ${CONFIG.WORKER_THREADS}`);
  const generation = resolveEmbeddingGeneration({ modelTier: "small" });
  const orchestrator = new WorkerOrchestrator(generation, "cpu");
  const pool = {
    generation,
    processFile: (input: Parameters<typeof orchestrator.processFile>[0]) => orchestrator.processFile(input),
    isHealthy: () => true,
  };
  fs.mkdirSync(path.dirname(lmdbPath), { recursive: true });
  const vectorDb = new VectorDB(store, CONFIG.VECTOR_DIM);
  const metaCache = new MetaCache(lmdbPath);
  const started = Date.now();
  const result = await initialSync({
    projectRoot: root,
    vectorDb,
    metaCache,
    generation,
    embedMode: "cpu",
    workerPool: pool as never,
  });
  const ms = Date.now() - started;
  const keys = Array.from(await metaCache.getKeysWithPrefix("")).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const lines = keys.map((k) => {
    const e = metaCache.get(k);
    return JSON.stringify({
      path: k,
      hash: e?.hash ?? null,
      mtimeMs: e?.mtimeMs ?? null,
      size: e?.size ?? null,
      hashVersion: e?.hashVersion ?? null,
      hasVectors: e?.hasVectors ?? null,
      docStatusRefresh: e?.docStatusRefresh ?? null,
      generation: e?.generation ?? null,
    });
  });
  fs.writeFileSync(metaFile, lines.length ? `${lines.join("\n")}\n` : "");
  const { generation: _g, embedMode: _m, registryExpectation: _r, ...counts } = result;
  fs.writeFileSync(resultFile, `${JSON.stringify({ ...counts, mark: embeddingGenerationMark(generation), ms })}\n`);
  await metaCache.close();
  await vectorDb.close();
  const usage = process.resourceUsage();
  process.stderr.write(
    `[node index] usage peak_rss=${usage.maxRSS} kB user_cpu_s=${(usage.userCPUTime / 1e6).toFixed(2)} sys_cpu_s=${(usage.systemCPUTime / 1e6).toFixed(2)}\n`,
  );
  process.exit(0);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
