// Compares Node's and gmaxd's answers line by line (key order ignored).
// A JSON parse error's text is the engine's own (V8 against serde_json), so
// "Invalid project registry JSON <path>: <text>" is compared up to the path.
// usage: node compare.mjs <names.txt> <node.jsonl> <rust.jsonl>
import * as fs from "node:fs";

const [namesFile, nodeFile, rustFile] = process.argv.slice(2);
const read = (f) => fs.readFileSync(f, "utf8").split("\n").filter((l) => l.trim());
const names = read(namesFile);
const node = read(nodeFile);
const rust = read(rustFile);
const canon = (v) => {
  if (Array.isArray(v)) return v.map(canon);
  if (v && typeof v === "object") {
    return Object.fromEntries(
      Object.keys(v)
        .sort()
        .map((k) => [k, canon(v[k])]),
    );
  }
  if (typeof v === "string") return v.replace(/^(Invalid project registry JSON [^:]+): .*$/s, "$1: <parse error>");
  return v;
};
let same = 0;
const diffs = [];
for (let i = 0; i < Math.max(names.length, node.length, rust.length); i++) {
  const a = node[i] === undefined ? "<missing>" : JSON.stringify(canon(JSON.parse(node[i])));
  const b = rust[i] === undefined ? "<missing>" : JSON.stringify(canon(JSON.parse(rust[i])));
  if (a === b) same++;
  else diffs.push(`${names[i] ?? i}\n  node: ${a}\n  rust: ${b}`);
}
console.log(`${same} of ${names.length} equal, ${diffs.length} differ`);
for (const d of diffs) console.log(d);
process.exit(diffs.length === 0 && node.length === names.length && rust.length === names.length ? 0 : 1);
