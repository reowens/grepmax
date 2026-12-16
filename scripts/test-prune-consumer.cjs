// The pinned readers supply historical fixtures. The installed package supplies native executables.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const crypto = require("node:crypto");
const baseline = require("./reference.cjs").reference().root;
const packageRoot = path.dirname(require.resolve("grepmax/package.json", {paths: [process.cwd()]}));
assert(packageRoot.startsWith(path.join(process.cwd(), "node_modules") + path.sep));
const {prepareCleanupRuntime, pruneVersions, runCleanupProcess} = require(path.join(baseline, "dist/lib/store/lance-cleanup.js"));
const {spawnSync} = require("node:child_process");
const {StoreLease} = require(path.join(baseline, "dist/lib/store/store-lease.js"));
const {readPruneState} = require(path.join(baseline, "dist/lib/store/prune-state.js"));
const fixtureAdmission = () => ({start() {}, approve() {}, check() {}, close() {}});
const lance = require(path.join(baseline, "dist/lib/store/lance-sdk.js"));
const sourceRoot = path.resolve(__dirname, "..");

const prepare = `
import json, sys, time
from pathlib import Path
import lance, pyarrow as pa
root = Path(sys.argv[1])
assert not root.exists()
table = pa.table({"id": ["protected"], "content": ["protected fixture"]})
ds = lance.write_dataset(table, str(root))
ds.tags.create("protected", ds.version)
ds = lance.write_dataset(pa.table({"id": [str(i) for i in range(100)], "content": ["obsolete fixture"] * 100}), str(root), mode="overwrite")
ds = lance.write_dataset(pa.table({"id": ["current"], "content": ["retainedneedle"]}), str(root), mode="overwrite")
time.sleep(0.02)
cutoff = time.time_ns() // 1_000_000
time.sleep(0.02)
ds = lance.write_dataset(pa.table({"id": ["tail"], "content": ["tail fixture"]}), str(root), mode="append")
print(json.dumps({"version": ds.version, "cutoffMs": cutoff, "tagged": ds.tags.get_version("protected")}))
`;
const verify = `
import json, sys
import lance
ds = lance.dataset(sys.argv[1])
assert ds.count_rows() == 2
assert set(ds.to_table()["id"].to_pylist()) == {"current", "tail"}
tagged = ds.tags.get_version("protected")
assert lance.dataset(sys.argv[1], version=tagged).to_table()["id"].to_pylist() == ["protected"]
print(json.dumps({"version": ds.version, "tagged": tagged, "rows": ds.count_rows()}))
`;
(async () => {
  const store = path.join(process.cwd(), "prune-consumer-store");
  fs.mkdirSync(store);
  let lease;
  let connection;
  try {
    const runtime = await prepareCleanupRuntime();
    assert.equal(runtime.script, path.join(baseline, "lance-maintenance/prune.py"));
    for (const file of ["prune.py", "pyproject.toml", "uv.lock"]) {
      const digest = root => crypto.createHash("sha256").update(fs.readFileSync(path.join(root, "lance-maintenance", file))).digest("hex");
      assert.equal(digest(baseline), digest(sourceRoot), `Reference ${file} changed`);
    }
    const cacheCheck = await runCleanupProcess(process.execPath, ["-e", `require(${JSON.stringify(path.join(baseline,"dist/lib/store/lance-cleanup.js"))}).prepareCleanupRuntime().catch(e=>{console.error(e);process.exitCode=1})`]);
    assert.equal(cacheCheck, "");
    const table = path.join(store, "chunks.lance");
    // Lance 12 halves transaction I/O concurrency; one slot stalls overwrites.
    // Override fixture creation only. Production pruning keeps its own limits.
    const prepared = JSON.parse(await runCleanupProcess(runtime.python, ["-I", "-c", prepare, table], {
      env: {LANCE_IO_THREADS: "2"},
    }));
    const cliStatus = () => {
      const run = spawnSync(path.join(packageRoot,"dist/gmax"),["recover","--table",table,"--json"],{encoding:"utf8",timeout:10000});
      assert.equal(run.status,0,run.stderr);
      return JSON.parse(run.stdout);
    };
    assert.equal(cliStatus().state,null);
    const packageVersion = JSON.parse(fs.readFileSync(path.join(packageRoot,"package.json"))).version;
    const versionRun = spawnSync(path.join(packageRoot,"dist/gmax"),["--version"],{encoding:"utf8",timeout:10000});
    assert.equal(versionRun.status,0,versionRun.stderr);
    assert.equal(versionRun.stdout.trim(),packageVersion);
    for (const prefix of [[],["--store",store],[`--store=${store}`],["--store","recover"]]) {
    for (const versionArgs of [["--version",String(prepared.version)],[`--version=${prepared.version}`]]) {
      const run = spawnSync(path.join(packageRoot,"dist/gmax"),[...prefix,"recover","--table",table,"--prune",...versionArgs,"--cutoff",new Date(prepared.cutoffMs).toISOString(),"--json"],{encoding:"utf8",timeout:10000});
      assert.equal(run.status,1,`Recovery must reach admission, not print the package version: ${run.stdout}`);
      const refusal = JSON.parse(run.stderr);
      assert.equal(refusal.outcome,"refused");
      assert.match(refusal.error,/autostart-disabled/);
      assert.equal(readPruneState(store),null,"CLI dispatch must not write a prune receipt before admission");
    }
    }
    lease = await StoreLease.acquireExclusive({storeDir: store, timeoutMs: 5000, role: "packed-consumer-fixture"});
    // A daemon may serve new reads of the protected current version while its
    // prune-only child deletes history. Keep the actual Node table open and
    // query throughout deletion; no writer or older reader is admitted.
    connection = await lance.connect(store, {session: new lance.Session(BigInt(16 * 1024**2), BigInt(8 * 1024**2))});
    const currentReader = await connection.openTable("chunks");
    let finished = false;
    const pending = pruneVersions(runtime, table, prepared.version, new Date(prepared.cutoffMs), {lease, admission: fixtureAdmission(), maxVersions: 128});
    const checked = pending.finally(() => { finished = true; });
    let concurrentReads = 0;
    while (!finished) {
      const rows = await currentReader.query().select(["id", "content"]).toArray();
      assert.deepEqual(rows.map(r => r.id).sort(), ["current", "tail"]);
      concurrentReads++;
      await new Promise(resolve => setTimeout(resolve, 10));
    }
    const result = await checked;
    assert(concurrentReads > 1, "Native pruning must overlap current-version Node reads");
    assert.equal(result.eligibleVersionsRemaining, 0);
    currentReader.close(); await connection.close(); connection = undefined;
    assert.equal(result.rewritten, false);
    assert(result.versionsRemoved > 0);
    assert(result.bytesRemoved > 0);
    const verified = JSON.parse(await runCleanupProcess(runtime.python, ["-I", "-c", verify, table]));
    assert.equal(verified.version, prepared.version);
    assert.equal(verified.tagged, prepared.tagged);
    const state = readPruneState(store);
    assert.equal(state.outcome, "completed");
    assert.deepEqual(state.result, result);
    assert.equal(cliStatus().state.outcome,"completed");
    await lease.release();
    lease = undefined;
    connection = await lance.connect(store, {session: new lance.Session(BigInt(16 * 1024**2), BigInt(8 * 1024**2))});
    assert.equal(await (await connection.openTable("chunks")).countRows(), 2);
    console.log("Packed prune runtime: locked setup, exact helper files, CLI version dispatch, exclusive deletion, protected/current rows, durable receipt and Node reopen passed");
  } finally {
    await connection?.close();
    await lease?.release();
    fs.rmSync(store, {recursive: true, force: true});
    fs.rmSync(`${store}.lease`, {recursive: true, force: true});
  }
})().catch(error => { console.error(error); process.exitCode = 1; });
