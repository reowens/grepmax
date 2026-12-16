// Node's answers for the review's pure steps on fixed inputs, written as
// JSON for gmaxd's unit tests (src/daemon/commands/llm/tests.rs). review.ts
// keeps its prompt builders and parser private, so a copy with an export
// line and absolute imports is written to $TMPDIR and loaded from there.
//
//   node --
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/llm/node-expected.ts");
