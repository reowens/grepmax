// gmax's embedding columns for each text, on the ONNX CPU path the worker
// takes (GraniteModel.runBatch, then ColbertModel.runBatch with those dense
// vectors), as JSON lines in the shape `gmaxd embed` prints.
// usage: tsx embed-rows.ts <models dir> <texts.json> <out.jsonl>
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/embed-rows.ts");
