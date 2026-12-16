// Node's answers for the R6-2g parser check: for every .md and .mdx file
// under each folder given (read only), markdownDocStatus on the whole file,
// markdownDocStatus on the head readMarkdownDocStatus reads first (whole
// lines of the first 4,096 bytes, "undefined" for Node's undefined), and
// readMarkdownDocStatus itself ({"error": message} when it throws). 1 JSON line per file, sorted by path; the
// Rust side is the ignored test in src/markdown/status/tests.rs.
//
// usage: tsx node-status.ts <out.jsonl> <dir>...
// The historical fixture implementation and its libraries share one Git pin.
import { historical } from "../../../../scripts/reference.cjs";
void historical("crates/gmaxd/check/markdown/node-status.ts");
