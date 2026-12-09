// Turns the edits `scripts/replay-row-keep.ts --emit` wrote into the file
// states both replays apply, 1 JSON line each: {"step","path","bytes"} with
// the path under <root> and the bytes as base64. Each edit is its before state
// then its after state; a before state equal to the path's last state is left
// out, so a file edited hunk by hunk is written once and then once per hunk.
// usage: node states.mjs <edits.jsonl> <root> <states.jsonl>
import { readFileSync, writeFileSync } from "node:fs";
import * as path from "node:path";

const [editsFile, root, out] = process.argv.slice(2);
if (!editsFile || !root || !out) {
  console.error("usage: node states.mjs <edits.jsonl> <root> <states.jsonl>");
  process.exit(2);
}
const last = new Map();
const lines = [];
for (const line of readFileSync(editsFile, "utf8").split("\n")) {
  if (!line) continue;
  const edit = JSON.parse(line);
  const p = path.join(path.resolve(root), edit.file);
  for (const bytes of [edit.before, edit.after]) {
    if (last.get(p) === bytes) continue;
    last.set(p, bytes);
    lines.push(JSON.stringify({ step: lines.length + 1, path: p, bytes }));
  }
}
writeFileSync(out, `${lines.join("\n")}\n`);
console.log(`${lines.length} states over ${last.size} files`);
