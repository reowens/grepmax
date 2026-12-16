// gmax's own rows for each listed file, before embedding, as JSON lines in the
// shape `gmaxd chunk` prints: processFile's skips (empty, binary,
// machine-generated), chunkSourceWithSkeleton, prepareChunks and the defaults
// insertBatch fills, without `id` and the embedding columns.
// usage: tsx chunk-rows.ts <list of absolute paths> <out.jsonl>
// Grammars load from $HOME/.gmax/grammars: run it with a scratch HOME.
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/chunk-rows.ts");
