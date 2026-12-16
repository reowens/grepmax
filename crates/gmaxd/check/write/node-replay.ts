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
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/write/node-replay.ts");
