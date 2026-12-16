// Node's side of the R6-2f check: gmax's own embedding-generation.ts,
// embedding-status.ts, readGlobalConfig and the project registry, answering
// what `gmaxd generation` answers, in the same shape.
//
//   tsx node-generation.ts home <dir>        1 JSON line for a gmax home
//   tsx node-generation.ts cases <jsonl>     1 answer line per case line
//
// A case's `contract` text stands in for mlx-embed-server/gemma-contract.json:
// the parsed object is placed in require.cache under the contract's path and
// gmax's modules are loaded fresh, so gemma2.ts digests it as it would the file.
// Run with HOME and GMAX_HOME set to scratch folders.
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/generation/node-generation.ts");
