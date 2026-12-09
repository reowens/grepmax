// Lists an indexed store's paths as replay lines for check/write/dump.ts and
// compare.mjs: 1 line per distinct path, sorted, each at the table's latest
// version, so every row is compared and none counts as a base row.
// usage: tsx steps.ts <store dir> <out.jsonl>
import { writeFileSync } from "node:fs";
import * as lancedb from "@lancedb/lancedb";

async function main() {
  const [store, out] = process.argv.slice(2);
  const conn = await lancedb.connect(store);
  const table = await conn.openTable("chunks");
  const version = await table.version();
  const paths = new Set<string>();
  for (const r of await table.query().select(["path"]).toArray()) paths.add(String(r.path));
  const sorted = Array.from(paths).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  writeFileSync(out, sorted.map((p, step) => JSON.stringify({ step, path: p, version, outcome: "index" })).join("\n") + "\n");
  console.log(`${sorted.length} paths at version ${version}`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
