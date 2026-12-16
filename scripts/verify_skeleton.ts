import * as path from "node:path";
import { VectorDB } from "../src/lib/store/vector-db";
import { escapeSqlString } from "../src/lib/utils/filter-builder";
import { ensureProjectPaths } from "../src/lib/utils/project-root";

async function main() {
  const paths = ensureProjectPaths(path.resolve(__dirname, ".."), { dryRun: true });
  const file = path.resolve(__dirname, "../crates/gmaxd/src/cli/read/skeleton.rs");
  const db = new VectorDB(paths.lancedbDir, undefined, undefined, { readOnly: true });

  try {
    const table = await db.ensureTable();
    const results = await table
      .query()
      .where(`path = '${escapeSqlString(file)}' AND is_anchor = true`)
      .limit(1)
      .toArray();

    console.log(`Found ${results.length} anchor chunks.`);
    if (!results.length) process.exitCode = 1;

    for (const r of results) {
      console.log(`File: ${r.path}`);
      const skel = r.file_skeleton;
      if (skel && typeof skel === "string" && skel.length > 0) {
        console.log(`✅ Has skeleton (${skel.length} chars)`);
        console.log(`${skel.substring(0, 50)}...`);
      } else {
        console.log("❌ No skeleton found!");
        process.exitCode = 1;
      }
      console.log("---");
    }
  } catch (e) {
    console.error(e);
    process.exitCode = 1;
  } finally {
    await db.close();
  }
}

main();
