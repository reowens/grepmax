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
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/index/node-index.ts");
