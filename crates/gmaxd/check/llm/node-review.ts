// Node's side of the review check: what daemon.ts's reviewCommit runs,
// `LlmServer.ensure()` then `reviewCommit`, against whatever GMAX_LLM_*
// names (the stub server). Prints the result as 1 JSON line.
// usage: tsx node-review.ts <project root> [commit ref]
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/llm/node-review.ts");
