import * as path from "node:path";

// A tool's argv[1] names the tool itself. Its children must enter the
// native CLI even when this module was loaded by tsx or a test runner.
export function nativeCli(): string {
  const entry = process.env.GMAX_BIN;
  return entry
    ? path.resolve(entry)
    : path.resolve(__dirname, "../../../dist/gmax");
}
