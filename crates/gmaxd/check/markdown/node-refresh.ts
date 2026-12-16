// Node's side of the R6-2g refresh check.
//
//   legacy <store dir> <meta.lmdb> [<path kept indexed>...]
//     Turns a fresh index into one written before the doc_status column:
//     every row's doc_status becomes null and every MetaCache entry loses
//     docStatusRefresh, except the paths named, which stay "indexed".
//   refresh <root> <store dir> <meta.lmdb>
//     refreshMarkdownDocStatus alone, as initialSync calls it before
//     coherence (the same policy, cached keys and stored paths). Prints
//     {"marker":bool,"errors":[[path,error],...]}, the shape
//     `gmaxd doc-status-refresh` prints.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 tsx node-refresh.ts ...
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/markdown/node-refresh.ts");
