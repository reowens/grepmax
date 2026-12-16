// Node's daemon watcher indexing for real, beside `gmaxd serve --watch`: the
// daemon's own WatcherManager.watchProject (the WatcherSubscription, a
// ProjectBatchProcessor with concurrency 1 and the startup catch-up through
// catchupScan, which queues only files the MetaCache does not describe), the
// real VectorDB on <store dir>, a real MetaCache at <meta.lmdb> and
// WorkerOrchestrator.processFile (CPU embedding) in process as the worker
// pool. The store is the index owner with its maintenance loop started, as
// in the daemon's start, so the path and id index checks run. No operation
// coordinator: each batch and catch-up runs directly, as WatcherManager does
// without runProjectOperation. Prints 1 JSON line per finished batch, the
// shape `gmaxd watch` and `gmaxd serve --watch` print:
//   {"batch":n,"lane":"live"|"background","files":[{"path","action","reason"}]}
// Per file: "requeue" when the batch requeued it (reason = its requeue reason),
// else "delete" when the batch deleted its meta entry, else "index" when it
// wrote one the processor counts as reindexed, else "skip". reason is null
// but for "requeue". The batch's "N reindexed, M requeued — reasons:" line
// must agree. Each catch-up scan's end prints
// "node-watch-index: catch-up Complete|Incomplete|Aborted|Failed" to stderr,
// as `gmaxd serve --watch` prints "catch-up <outcome>". Based on node-watch.ts,
// which has a dry worker and store.
//
// usage: HOME=<scratch with models and grammars> GMAX_HOME=<scratch> \
//   GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 GMAX_WORKER_THREADS=1 \
//   tsx node-watch-index.ts --store <dir> --meta <meta.lmdb> [--mark-out <file>] --root <dir>
// --mark-out writes embeddingGenerationMark(generation), the mark the entries
// carry, for `gmaxd serve --watch --generation-mark`. SIGTERM stops after the
// batch in flight, unwatches the root, closes the MetaCache and the store
// (lmdb-js commits asynchronously), prints peak memory and CPU and exits 0.
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/index/node-watch-index.ts");
