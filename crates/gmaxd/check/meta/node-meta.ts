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
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/meta/node-meta.ts");
