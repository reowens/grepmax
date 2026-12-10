// Node's side of the R6-2g refresh check.
//
//   legacy <store dir> <meta.lmdb> [<path kept indexed>...]
//     Turns a fresh index into one written before the doc_status column:
//     every row's doc_status becomes null and every MetaCache entry loses
//     docStatusRefresh, except the paths named, which stay "indexed".
//   refresh <root> <store dir> <meta.lmdb>
//     refreshMarkdownDocStatus alone, as initialSync calls it before
//     coherence (the same policy, cached keys and stored paths). Prints
//     {"marker":bool,"errors":[[path,error],...]}, the shape
//     `gmaxd doc-status-refresh` prints.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> GMAX_NO_DAEMON=1 GMAX_SECONDARY_STORE=1 tsx node-refresh.ts ...
import * as os from "node:os";
import * as path from "node:path";

if (!process.env.HOME || !process.env.GMAX_HOME) {
  process.stderr.write("node-refresh: set HOME and GMAX_HOME to scratch folders\n");
  process.exit(2);
}
const live = path.join(os.userInfo().homedir, ".gmax");
if (path.resolve(process.env.GMAX_HOME) === live || path.resolve(process.env.HOME) === os.userInfo().homedir) {
  process.stderr.write("node-refresh: HOME or GMAX_HOME is the live one\n");
  process.exit(2);
}
if (process.env.GMAX_NO_DAEMON !== "1" || process.env.GMAX_SECONDARY_STORE !== "1") {
  process.stderr.write("node-refresh: set GMAX_NO_DAEMON=1 and GMAX_SECONDARY_STORE=1\n");
  process.exit(2);
}

const src = "../../../../src/lib";

async function legacy(store: string, lmdbPath: string, keep: string[]) {
  const lancedb = await import("@lancedb/lancedb");
  const { MetaCache } = await import(`${src}/store/meta-cache`);
  const conn = await lancedb.connect(store);
  const table = await conn.openTable("chunks");
  const before = await table.countRows("doc_status IS NOT NULL");
  await table.update({ where: "doc_status IS NOT NULL", valuesSql: { doc_status: "NULL" } });
  table.close();
  const cache = new MetaCache(lmdbPath);
  // biome-ignore lint/suspicious/noExplicitAny: the check writes raw entries.
  const db = (cache as any).db;
  let stripped = 0;
  for (const key of await cache.getKeysWithPrefix("")) {
    const entry = cache.get(key);
    if (!entry?.docStatusRefresh || keep.includes(key)) continue;
    const { docStatusRefresh: _d, ...rest } = entry;
    db.putSync(key, rest);
    stripped++;
  }
  await cache.flushed();
  await cache.close();
  console.log(JSON.stringify({ rowsNulled: before, entriesStripped: stripped, keptIndexed: keep.length }));
}

async function refresh(rootArg: string, store: string, lmdbPath: string) {
  const { CONFIG } = await import("../../../../src/config");
  const { VectorDB } = await import(`${src}/store/vector-db`);
  const { MetaCache } = await import(`${src}/store/meta-cache`);
  const { ProjectFilePolicy } = await import(`${src}/index/file-policy`);
  const { createWalkState } = await import(`${src}/index/walker`);
  const { refreshMarkdownDocStatus } = await import(`${src}/index/markdown-status-refresh`);
  const root = path.resolve(rootArg);
  const rootPrefix = root.endsWith("/") ? root : `${root}/`;
  const vectorDb = new VectorDB(store, CONFIG.VECTOR_DIM);
  const cache = new MetaCache(lmdbPath);
  const policy = new ProjectFilePolicy(root, { additionalPatterns: ["**/.git/**", "**/.gmax/**"] });
  const projectKeys = await cache.getKeysWithPrefix(rootPrefix);
  const vectorPaths = await vectorDb.getDistinctPathsForPrefix(rootPrefix);
  const state = createWalkState();
  try {
    await refreshMarkdownDocStatus(policy, cache, vectorDb, projectKeys, vectorPaths, state, () => false);
  } catch (error) {
    state.errors.push({ path: root, error });
  }
  const errors = state.errors.map((e: { path: string; error: unknown }) => [
    e.path,
    e.error instanceof Error ? e.error.message : String(e.error),
  ]);
  console.log(JSON.stringify({ marker: cache.hasDocStatusRefresh(root), errors }));
  await cache.close();
  await vectorDb.close();
}

async function main() {
  const [cmd, ...args] = process.argv.slice(2);
  if (cmd === "legacy" && args.length >= 2) return legacy(args[0], args[1], args.slice(2));
  if (cmd === "refresh" && args.length === 3) return refresh(args[0], args[1], args[2]);
  process.stderr.write("usage: node-refresh.ts legacy <store> <meta.lmdb> [<path>...] | refresh <root> <store> <meta.lmdb>\n");
  process.exit(2);
}

main().then(
  () => process.exit(0),
  (e) => {
    console.error(e);
    process.exit(1);
  },
);
