#!/usr/bin/env node
// Top-10 ids for a stored row's own vector, with gmax's LanceDB Node binding,
// read-only. usage: node search.cjs <dir whose node_modules has @lancedb/lancedb> <store dir> <row id>
const path = require("node:path");

async function main() {
  const [lancedbRoot, storeDir, rowId] = process.argv.slice(2);
  const lancedb = require(
    require.resolve("@lancedb/lancedb", { paths: [lancedbRoot] }),
  );
  const db = await lancedb.connect(storeDir);
  const table = await db.openTable("chunks");
  const [row] = await table
    .query()
    .where(`id = '${rowId.replace(/'/g, "''")}'`)
    .select(["vector"])
    .limit(1)
    .toArray();
  if (!row) throw new Error(`no row ${rowId}`);
  const hits = await table
    .vectorSearch(Array.from(row.vector))
    .distanceType("l2")
    .select(["id"])
    .limit(10)
    .toArray();
  console.log(JSON.stringify(hits.map((h) => h.id)));
}
main().catch((e) => {
  console.error(e);
  process.exit(1);
});
