// Writes a small gmax store from prepared rows and their embedding columns,
// through gmax's own VectorDB.insertBatch and buildMissingFTSIndex, so the same
// chunks can be searched with Node's and gmaxd's vectors. Each row's id is
// derived from its path and chunk index, so 2 stores built from the same rows
// share ids (the searchers' tie order).
// usage: tsx build-store.ts <rows.jsonl> <embeddings.jsonl> <new store dir>
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/build-store.ts");
