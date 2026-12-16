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
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/watch/node-watch.ts");
