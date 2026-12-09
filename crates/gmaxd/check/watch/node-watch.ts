// Node's watcher with a worker pool that only reads files: gmax's own
// startWatcher, WatcherSubscription and ProjectBatchProcessor, with
// concurrency 1, an in-memory meta cache and a store that writes nothing.
// Prints 1 JSON line per finished batch, the shape `gmaxd watch` prints:
//   {"batch":n,"lane":"live"|"background","files":[{"path","action","reason"}]}
// Per file: "requeue" when the batch requeued it (reason = its requeue reason),
// else "delete" when the batch deleted its meta entry, else "index" when it
// wrote one the processor counts as reindexed, else "skip" (nothing written,
// or only a new mtime on equal content). reason is null but for "requeue".
// The batch's "N reindexed, M requeued — reasons:" line must agree.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> tsx node-watch.ts --root <dir>
// GMAX_DRY_DELAY=<path>:<ms> holds the read of 1 file (absolute, or relative
// to the root) open for <ms> between its first stat and its bytes, so a write
// in that window fails the read the way the real worker's readFileSnapshot does.
// SIGTERM stops after the batch in flight.
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

// config.ts reads GMAX_HOME when it loads, so gmax's modules load only after this.
if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-watch: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const live = path.join(os.userInfo().homedir, ".gmax");
if (path.resolve(process.env.GMAX_HOME) === live) {
  process.stderr.write("node-watch: GMAX_HOME is the live ~/.gmax\n");
  process.exit(2);
}

const src = "../../../../src/lib";
type Action = "index" | "delete" | "skip" | "requeue";
type Outcome = { action: Action; reason: string | null };

function argRoot(): string {
  const i = process.argv.indexOf("--root");
  if (i < 0 || !process.argv[i + 1]) {
    process.stderr.write("usage: node-watch.ts --root <dir>\n");
    process.exit(2);
  }
  return fs.realpathSync(path.resolve(process.argv[i + 1]));
}

const root = argRoot();

function readDelay(): { file: string; ms: number } | null {
  const raw = process.env.GMAX_DRY_DELAY;
  if (!raw) return null;
  const cut = raw.lastIndexOf(":");
  const ms = Number(raw.slice(cut + 1));
  if (cut <= 0 || !Number.isFinite(ms)) throw new Error(`bad GMAX_DRY_DELAY ${raw}`);
  return { file: path.resolve(root, raw.slice(0, cut)), ms };
}
const delay = readDelay();
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

const meta = new Map<string, any>();
const metaCache = {
  get: (p: string) => meta.get(p),
  put: (p: string, entry: any) => {
    meta.set(p, entry);
    current?.puts.set(p, entry.hash);
  },
  delete: (p: string) => {
    meta.delete(p);
    current?.deletes.add(p);
  },
  getKeysWithPrefix: async (prefix: string) =>
    new Set([...meta.keys()].filter((k) => k.startsWith(prefix))),
  hasDocStatusRefresh: () => true,
  commitDocStatusRefresh: async () => {},
};

const vectorDb = {
  checkDiskPressure: () => "ok",
  getDistinctPathsForPrefix: async () => new Set<string>(),
  getStoredRows: async () => undefined,
  insertBatch: async () => {},
  deletePaths: async () => {},
  deletePathsExcludingIds: async () => {},
  compactIfNeeded: async () => {},
  hasDocStatusColumn: async () => true,
};

const workerPool = {
  generation: { fingerprint: "dry" },
  embedMode: "gpu" as const,
  isHealthy: () => true,
  backgroundIndexingAllowance: () => 1,
  async processFile(input: { absolutePath: string; projectRoot: string }) {
    const abs = input.absolutePath;
    let before: fs.Stats | null = null;
    if (delay && abs === delay.file) {
      before = fs.statSync(abs);
      await sleep(delay.ms);
    }
    const { computeContentHash, readFileSnapshot } = await import(`${src}/utils/file-utils`);
    const snap = await readFileSnapshot(abs, { projectRoot: input.projectRoot });
    if (before && (before.mtimeMs !== snap.mtimeMs || before.size !== snap.size))
      throw new Error("File changed during read");
    return {
      vectors: [],
      hash: computeContentHash(snap.buffer, abs),
      mtimeMs: snap.mtimeMs,
      size: snap.size,
    };
  },
};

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
  process.stderr.write(`node-watch: ${msg}\n`);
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
  if (stopping) process.exit(0);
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
  const { ProjectBatchProcessor } = await import(`${src}/index/batch-processor`);
  const { startWatcher } = await import(`${src}/index/watcher`);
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
      prior: new Map([...work.keys()].map((f) => [f, meta.get(f)?.hash])),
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

  const handle = await startWatcher({
    projectRoot: root,
    dataDir: path.join(process.env.GMAX_HOME!, "data"),
    metaCache: metaCache as any,
    vectorDb: vectorDb as any,
    ...({ workerPool, concurrency: 1 } as object),
  });
  process.stderr.write(`node-watch: watching ${root}\n`);
  process.on("SIGTERM", () => {
    stopping = true;
    if (!current) process.exit(0);
  });
  void handle;
}

main().catch((err) => fail(String(err?.stack ?? err)));
