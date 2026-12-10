// Node's watcher indexing for real, beside `gmaxd serve --watch`: gmax's own
// startWatcher, WatcherSubscription and ProjectBatchProcessor with
// concurrency 1, the real VectorDB on <store dir>, a real MetaCache at
// <meta.lmdb> and WorkerOrchestrator.processFile (CPU embedding) in process
// as the worker pool. Prints 1 JSON line per finished batch, the shape
// `gmaxd watch` and `gmaxd serve --watch` print:
//   {"batch":n,"lane":"live"|"background","files":[{"path","action","reason"}]}
// Per file: "requeue" when the batch requeued it (reason = its requeue reason),
// else "delete" when the batch deleted its meta entry, else "index" when it
// wrote one the processor counts as reindexed, else "skip". reason is null
// but for "requeue". The batch's "N reindexed, M requeued — reasons:" line
// must agree. Based on node-watch.ts, which has a dry worker and store.
//
// usage: HOME=<scratch with models and grammars> GMAX_HOME=<scratch> \
//   GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1 \
//   tsx node-watch-index.ts --store <dir> --meta <meta.lmdb> [--mark-out <file>] --root <dir>
// --mark-out writes embeddingGenerationMark(generation), the mark the entries
// carry, for `gmaxd serve --watch --generation-mark`. SIGTERM stops after the
// batch in flight, closes the watcher, the MetaCache and the store (lmdb-js
// commits asynchronously), prints peak memory and CPU and exits 0.
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

// config.ts reads GMAX_HOME when it loads, so gmax's modules load only after this.
if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-watch-index: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const live = path.join(os.userInfo().homedir, ".gmax");
if (path.resolve(process.env.GMAX_HOME) === live || path.resolve(process.env.HOME) === os.userInfo().homedir) {
  process.stderr.write("node-watch-index: HOME or GMAX_HOME is the live one\n");
  process.exit(2);
}
// GMAX_SECONDARY_STORE=1 keeps installedUserDaemonService from naming
// gmax.service and GMAX_NO_DAEMON=1 starts no daemon. GMAX_NO_AUTOSTART=1 is
// not usable: it quarantines every store write (storeMutationDeniedReason).
if (process.env.GMAX_NO_DAEMON !== "1" || process.env.GMAX_SECONDARY_STORE !== "1" || process.env.GMAX_WORKER_THREADS !== "1") {
  process.stderr.write("node-watch-index: set GMAX_NO_DAEMON=1, GMAX_SECONDARY_STORE=1 and GMAX_WORKER_THREADS=1\n");
  process.exit(2);
}
// Only batch lines go to stdout.
console.log = (...args: unknown[]) => console.error(...args);

const src = "../../../../src/lib";
type Action = "index" | "delete" | "skip" | "requeue";
type Outcome = { action: Action; reason: string | null };

function arg(name: string): string | undefined {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

const rootArg = arg("--root");
const storeDir = arg("--store");
const metaPath = arg("--meta");
if (!rootArg || !storeDir || !metaPath) {
  process.stderr.write("usage: node-watch-index.ts --store <dir> --meta <meta.lmdb> [--mark-out <file>] --root <dir>\n");
  process.exit(2);
}
const root = fs.realpathSync(path.resolve(rootArg));

// The real MetaCache, with its put and delete recorded for the open batch.
let metaCache: any;
let vectorDb: any;

// One batch from hand-out to its "Batch complete" line.
type Recording = {
  n: number;
  lane: "live" | "background";
  files: string[];
  // The hash each file's meta entry had at hand-out, and the one written.
  prior: Map<string, string | undefined>;
  puts: Map<string, string>;
  forced: Set<string>;
  deletes: Set<string>;
  requeues: Map<string, string>;
  reasonSeen: string | null;
  frozen: boolean;
  complete: string | null;
};
let current: Recording | null = null;
let batches = 0;
let stopping = false;
// The count from the processor's "Processing N changed files" line, logged
// inside the hand-out before processBatch returns.
let handedOut: number | null = null;

function fail(msg: string): never {
  process.stderr.write(`node-watch-index: ${msg}\n`);
  process.exit(3);
}

function finish(rec: Recording): void {
  current = null;
  if (!rec.complete) fail(`batch ${rec.n} ended with no "Batch complete" line`);
  const m = /(\d+) reindexed, (\d+) requeued .*?(?: — reasons: (.*))?$/.exec(rec.complete);
  if (!m) fail(`unreadable summary: ${rec.complete}`);
  const logged = new Map<string, number>();
  for (const part of (m[3] ?? "").split(", ").filter(Boolean)) {
    const [reason, count] = part.split("=");
    logged.set(reason, Number(count));
  }
  const mine = new Map<string, number>();
  for (const reason of rec.requeues.values()) mine.set(reason, (mine.get(reason) ?? 0) + 1);
  const key = (x: Map<string, number>) => JSON.stringify([...x].sort());
  if (Number(m[2]) !== rec.requeues.size || key(logged) !== key(mine))
    fail(`batch ${rec.n} requeues ${key(mine)} differ from the log's ${rec.complete}`);
  // processOne counts every delete and every replaced entry as reindexed, and
  // an entry rewritten with an equal hash (not forced) as not.
  const reindexed = (abs: string) =>
    rec.puts.has(abs) && (rec.forced.has(abs) || rec.prior.get(abs) === undefined || rec.prior.get(abs) !== rec.puts.get(abs));
  const files = rec.files
    .map((abs) => {
      const reason = rec.requeues.get(abs);
      const outcome: Outcome =
        reason !== undefined
          ? { action: "requeue", reason }
          : rec.deletes.has(abs)
            ? { action: "delete", reason: null }
            : reindexed(abs)
              ? { action: "index", reason: null }
              : { action: "skip", reason: null };
      return { path: path.relative(root, abs), ...outcome };
    })
    .sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  const counted =
    files.filter((f) => f.action === "index" || f.action === "delete" || f.reason === "delete-recheck").length;
  if (counted !== Number(m[1])) fail(`batch ${rec.n} has ${counted} reindexed files, the log says ${rec.complete}`);
  process.stdout.write(`${JSON.stringify({ batch: rec.n, lane: rec.lane, files })}\n`);
  if (stopping) void shutdown();
}

let handle: { close: () => Promise<void> } | null = null;
let shuttingDown = false;
async function shutdown(): Promise<void> {
  if (shuttingDown) return;
  shuttingDown = true;
  try {
    await handle?.close();
    await metaCache?.close();
    await vectorDb?.close();
  } catch (err) {
    fail(`close failed: ${String((err as Error)?.stack ?? err)}`);
  }
  const usage = process.resourceUsage();
  process.stderr.write(
    `node-watch-index: usage peak_rss=${usage.maxRSS} kB user_cpu_s=${(usage.userCPUTime / 1e6).toFixed(2)} sys_cpu_s=${(usage.systemCPUTime / 1e6).toFixed(2)}\n`,
  );
  process.exit(0);
}

// The processor's own lines: the hand-out count and the batch summary.
const stderrWrite = process.stderr.write.bind(process.stderr);
process.stderr.write = ((chunk: any, ...rest: any[]) => {
  const text = String(chunk);
  const processing = /\] Processing (\d+) changed files/.exec(text);
  if (processing) handedOut = Number(processing[1]);
  if (text.includes("] Batch complete: ")) {
    if (!current) fail(`"${text.trim()}" with no batch handed out`);
    current.complete = text.trim();
    current.frozen = true;
  }
  if (text.includes("Batch processing failed")) {
    stderrWrite(chunk, ...rest);
    fail(`batch ${current?.n ?? "?"} failed`);
  }
  return stderrWrite(chunk, ...rest);
}) as typeof process.stderr.write;

async function main() {
  const { CONFIG } = await import("../../../../src/config");
  const { VectorDB } = await import(`${src}/store/vector-db`);
  const { MetaCache } = await import(`${src}/store/meta-cache`);
  const { WorkerOrchestrator } = await import(`${src}/workers/orchestrator`);
  const { resolveEmbeddingGeneration, embeddingGenerationMark } = await import(`${src}/index/embedding-generation`);
  const { ProjectBatchProcessor } = await import(`${src}/index/batch-processor`);
  const { startWatcher } = await import(`${src}/index/watcher`);
  if (CONFIG.WORKER_THREADS !== 1) throw new Error(`WORKER_THREADS is ${CONFIG.WORKER_THREADS}`);

  const generation = resolveEmbeddingGeneration({ modelTier: "small" });
  const markOut = arg("--mark-out");
  if (markOut) fs.writeFileSync(markOut, `${embeddingGenerationMark(generation)}\n`);
  const orchestrator = new WorkerOrchestrator(generation, "cpu");
  const workerPool = {
    generation,
    embedMode: "cpu" as const,
    isHealthy: () => true,
    backgroundIndexingAllowance: () => 1,
    processFile: (input: Parameters<typeof orchestrator.processFile>[0]) => orchestrator.processFile(input),
  };
  fs.mkdirSync(path.dirname(metaPath!), { recursive: true });
  vectorDb = new VectorDB(storeDir!, CONFIG.VECTOR_DIM);
  metaCache = new MetaCache(metaPath!);
  const put = metaCache.put.bind(metaCache);
  const del = metaCache.delete.bind(metaCache);
  metaCache.put = (p: string, entry: any, ...rest: unknown[]) => {
    current?.puts.set(p, entry.hash);
    return put(p, entry, ...rest);
  };
  metaCache.delete = (p: string) => {
    current?.deletes.add(p);
    return del(p);
  };

  // countRequeue(reason) runs requeueReasons.set(reason, n) just before
  // requeuePath hands the same file to enqueueWork; paths are absolute, reasons
  // are not, so the last non-path string key set to a number is the reason.
  const mapSet = Map.prototype.set;
  Map.prototype.set = function (this: Map<unknown, unknown>, key: unknown, value: unknown) {
    if (current && !current.frozen && typeof key === "string" && typeof value === "number" && !key.startsWith("/"))
      current.reasonSeen = key;
    return mapSet.call(this, key, value) as any;
  };

  const proto = ProjectBatchProcessor.prototype as any;
  const enqueueWork = proto.enqueueWork;
  proto.enqueueWork = function (absPath: string, event: string, work: unknown, freshEvent?: boolean) {
    if (current && !current.frozen && !freshEvent && current.files.includes(absPath)) {
      if (current.reasonSeen === null) fail(`requeue of ${absPath} with no reason seen`);
      current.requeues.set(absPath, current.reasonSeen);
      current.reasonSeen = null;
    }
    return enqueueWork.call(this, absPath, event, work, freshEvent);
  };

  const processBatch = proto.processBatch;
  proto.processBatch = function (signal: AbortSignal) {
    const run: Promise<void> = processBatch.call(this, signal);
    if (!this.processing) return run;
    if (current) fail("a batch was handed out while another was open");
    const work: Map<string, { kind: string }> = this.activeWork;
    const kinds = new Set([...work.values()].map((w) => w.kind));
    if (kinds.size !== 1) fail(`batch of mixed kinds ${[...kinds].join(",")}`);
    const rec: Recording = {
      n: ++batches,
      lane: kinds.has("live") ? "live" : "background",
      files: [...work.keys()],
      prior: new Map([...work.keys()].map((f) => [f, metaCache.get(f)?.hash])),
      puts: new Map(),
      forced: new Set([...work.keys()].filter((f) => this.forcedReprocess.has(f))),
      deletes: new Set(),
      requeues: new Map(),
      reasonSeen: null,
      frozen: false,
      complete: null,
    };
    if (handedOut !== rec.files.length)
      fail(`"Processing ${handedOut} changed files" does not match the ${rec.files.length} handed out`);
    handedOut = null;
    current = rec;
    return run.finally(() => finish(rec));
  };

  handle = await startWatcher({
    projectRoot: root,
    dataDir: path.join(process.env.GMAX_HOME!, "data"),
    metaCache,
    vectorDb,
    ...({ workerPool, concurrency: 1 } as object),
  });
  process.stderr.write(`node-watch-index: watching ${root}\n`);
  process.on("SIGTERM", () => {
    stopping = true;
    if (!current) void shutdown();
  });
}

main().catch((err) => fail(String(err?.stack ?? err)));
