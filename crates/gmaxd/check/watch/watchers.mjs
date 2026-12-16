// Node's watcher store (src/lib/utils/watcher-store.ts) against gmaxd's
// (daemon/watcher_store) on long project roots holding characters 0 to 4:
// each side applies the same ops to its own copy of a store, and the stored
// key bytes and every list must match. Then each side lists the store the
// other wrote. The legacy case starts from keys an older gmax wrote
// unescaped (lmdb-js with a long string). The nested case writes a
// per-project watcher's entry with `heartbeat`'s nested `indexState`, and
// the extensions case one holding msgpackr's extension values.
//
// usage: node watchers.mjs --rust-test <gmaxd test binary> --out <scratch dir>
// The test binary is the `cargo test --release -p gmaxd --no-run` one.
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as path from "node:path";
import { parseArgs } from "node:util";
import { open } from "lmdb";

const { values } = parseArgs({
  options: { "rust-test": { type: "string" }, out: { type: "string" } },
});
if (!values["rust-test"] || !values.out) {
  console.error(
    "usage: node watchers.mjs --rust-test <gmaxd test binary> --out <scratch dir>",
  );
  process.exit(2);
}
import { reference } from "../../../../scripts/reference.cjs";
const repo = reference().root;
const out = path.resolve(values.out);
fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });
const pid = process.pid;
const storeOf = (home) => path.join(home, "cache", "watchers.lmdb");
// The `indexState` the Rust side's "standalone" op writes
// (daemon/watcher_store/tests.rs `watchers_differential`), in its key order.
const NESTED_STATE = {
  indexing: true,
  pendingFiles: 3,
  queue: { live: 1, catchup: 0, cleanup: 0, activeFiles: 1, oldestLiveEditAgeMs: 1500 },
  failedFiles: 0,
  degraded: false,
  watcherMode: "native",
  watcherReason: "r\x01",
  catchupRunning: false,
  watcherRecovery: {
    gapCount: 2,
    terminalErrorCount: 0,
    coveredGapCount: 1,
    outstandingGapCount: 1,
    reconciliationNeeded: true,
    lastGapAt: 5,
    lastTerminalErrorAt: null,
    scanCount: 1,
    lastScan: { id: 1, startedAt: 6, gapCountAtStart: 1, terminalErrorCountAtStart: 0, outcome: "complete", finishedAt: 7 },
    lastCompleteScan: null,
    lastAttemptFailure: null,
    exclusions: null,
  },
};

// The four null placeholders represent unset snapshot fields. Both JSON
// encoders omit undefined object properties, while preserving real nulls.
function snapshot(state) {
  for (const key of ["lastTerminalErrorAt", "lastCompleteScan", "lastAttemptFailure", "exclusions"])
    state.watcherRecovery[key] = undefined;
  return state;
}

function node(home, ops) {
  const script = `
const s = await import(${JSON.stringify(path.join(repo, "src/lib/utils/watcher-store.ts"))});
const lists = [];
for (const op of ${JSON.stringify(ops)}) {
  if (op.op === "register") s.registerWatcher({ pid: ${pid}, projectRoot: op.root, startTime: 1, status: "watching" });
  else if (op.op === "list") lists.push(s.listWatchers({ includeStale: op.stale }).map((w) => w.projectRoot));
  else if (op.op === "heartbeat") s.heartbeat(${pid});
  else if (op.op === "unregisterRoot") s.unregisterWatcherByRoot(op.root);
  else if (op.op === "standalone") s.registerWatcher({ pid: ${pid}, projectRoot: op.root, startTime: 1, status: "watching" });
  else if (op.op === "nestedHeartbeat") {
    const state = (${snapshot})(${JSON.stringify(NESTED_STATE)});
    s.heartbeat(${pid}, state);
  } else if (op.op === "states") lists.push(s.listWatchers({ includeStale: true }).map((w) => w.indexState ?? null));
  else if (op.op === "extRegister")
    s.registerWatcher({ pid: ${pid}, projectRoot: op.root, startTime: new Date(1796887186784), status: "watching", tags: new Set(["a", 1]), pattern: /x\\//g, failure: new TypeError("bad"), sizes: new Uint16Array([1, 2]), seen: new Date(NaN), state: { at: new Date(0) } });
  else if (op.op === "printed") lists.push(s.listWatchers({ includeStale: true }).map((w) => op.keys.map((k) => String(w[k]))));
  await s.unregisterDaemon();
}
console.log(JSON.stringify(lists));
`;
  const run = spawnSync(
    path.join(repo, "node_modules/.bin/tsx"),
    ["--input-type=module", "-e", script],
    {
      env: { ...process.env, HOME: home, GMAX_HOME: home },
      encoding: "utf8",
    },
  );
  if (run.status !== 0) throw new Error(`node side failed: ${run.stderr}`);
  return JSON.parse(run.stdout.trim().split("\n").pop());
}

function rust(home, ops) {
  const spec = path.join(home, "ops.json");
  const result = path.join(home, "lists.json");
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(
    spec,
    JSON.stringify({ store: storeOf(home), pid, ops, out: result }),
  );
  const run = spawnSync(
    values["rust-test"],
    [
      "--ignored",
      "--exact",
      "daemon::watcher_store::tests::watchers_differential",
    ],
    { env: { ...process.env, GMAXD_WATCHERS_OPS: spec }, encoding: "utf8" },
  );
  if (run.status !== 0)
    throw new Error(`rust side failed: ${run.stdout}${run.stderr}`);
  return JSON.parse(fs.readFileSync(result, "utf8"));
}

function keys(home) {
  const db = open({
    path: storeOf(home),
    keyEncoding: "binary",
    readOnly: true,
  });
  try {
    return [...db.getKeys()].map((k) => Buffer.from(k).toString("hex"));
  } finally {
    db.close();
  }
}

function copy(from, to) {
  fs.mkdirSync(path.join(to, "cache"), { recursive: true });
  fs.cpSync(storeOf(from), storeOf(to), { recursive: true });
}

let differences = 0;
function same(label, a, b) {
  const ok = JSON.stringify(a) === JSON.stringify(b);
  if (!ok) differences++;
  console.log(`${ok ? "same" : "DIFFERENT"} ${label}`);
  if (!ok)
    console.log(`  node ${JSON.stringify(a)}\n  rust ${JSON.stringify(b)}`);
}

const long = `/w/${"r".repeat(70)}`;
const roots = [
  `${long}\x00a`,
  `${long}\x01b`,
  `${long}\x02c`,
  `${long}\x03\x04d`,
  `${long}\x04\x04e`,
  `\x01${"s".repeat(70)}`,
  "/w/short\x01",
];
const home = (name) => path.join(out, name);

// 1. Both sides register the same roots: the same key bytes and lists.
const write = [
  ...roots.map((root) => ({ op: "register", root })),
  { op: "list", stale: true },
];
const written = node(home("node"), write);
same("write: lists", written, rust(home("rust"), write));
same("write: key bytes", keys(home("node")), keys(home("rust")));
same(
  "write: lists hold every root",
  [...roots].sort(),
  node(home("node"), [{ op: "list", stale: true }])[0]
    .slice()
    .sort(),
);

// 2. Each side lists the store the other wrote.
copy(home("rust"), home("node-reads-rust"));
copy(home("node"), home("rust-reads-node"));
// Both lists, so each side's liveness check runs on the other's values; each
// must list every root written (this process is alive).
const read = [
  { op: "list", stale: true },
  { op: "list", stale: false },
];
same(
  "cross: node lists rust's store",
  [written[0], written[0]],
  node(home("node-reads-rust"), read),
);
same(
  "cross: rust lists node's store",
  [written[0], written[0]],
  rust(home("rust-reads-node"), read),
);

// 3. Keys an older gmax wrote: listed, moved by the heartbeat, pruned when
// dead, removed by root; a 4 before a 0 to 4 leaves another root's key.
const one = `${long}\x01b`;
const two = `${long}\x02c`;
const four = `${long}\x04d`;
const dead = `${long}\x01dead`;
const other = `${long}\x01x`;
fs.mkdirSync(path.join(home("legacy"), "cache"), { recursive: true });
const seed = open({ path: storeOf(home("legacy")), compression: true });
for (const [root, p] of [
  [one, pid],
  [two, pid],
  [four, pid],
  [dead, 999_999_999],
])
  seed.putSync(root, {
    pid: p,
    projectRoot: root,
    startTime: 1,
    status: "watching",
    lastHeartbeat: Date.now(),
  });
await seed.close();
copy(home("legacy"), home("legacy-node"));
copy(home("legacy"), home("legacy-rust"));
const legacy = [
  { op: "list", stale: true },
  { op: "list", stale: false },
  { op: "heartbeat" },
  { op: "unregisterRoot", root: four },
  { op: "register", root: other },
  { op: "unregisterRoot", root: `${long}\x04\x01x` },
  { op: "list", stale: true },
];
same(
  "legacy: lists",
  node(home("legacy-node"), legacy),
  rust(home("legacy-rust"), legacy),
);
same("legacy: key bytes", keys(home("legacy-node")), keys(home("legacy-rust")));

// 4. A per-project watcher's entry with a nested `indexState`: each side
// reads back what it wrote, and the entry the other side wrote.
// The heartbeat is its own op: lmdb-js commits the register's put later.
const nestedOps = [{ op: "standalone", root: `${long}\x01n` }, { op: "nestedHeartbeat" }, { op: "states" }];
const expected = [[snapshot(structuredClone(NESTED_STATE))]];
same("nested: node reads its own", node(home("nested-node"), nestedOps), expected);
same("nested: rust reads its own", rust(home("nested-rust"), nestedOps), expected);
copy(home("nested-rust"), home("nested-node-reads-rust"));
copy(home("nested-node"), home("nested-rust-reads-node"));
same("nested: node reads rust's", node(home("nested-node-reads-rust"), [{ op: "states" }]), expected);
same("nested: rust reads node's", rust(home("nested-rust-reads-node"), [{ op: "states" }]), expected);

// 5. An entry holding msgpackr's extension values (a Date, a Set, a RegExp,
// an Error, a typed array, an invalid Date), as Node's store writes them:
// each value printed as a template string prints it, UTC fixed for a
// Date's own string.
process.env.TZ = "UTC";
const extKeys = ["pid", "startTime", "tags", "pattern", "failure", "sizes", "seen", "state"];
const extOps = [{ op: "extRegister", root: "/r/ext" }, { op: "printed", keys: extKeys }];
const printed = node(home("ext-node"), extOps);
copy(home("ext-node"), home("ext-rust-reads-node"));
same("extensions: rust prints node's", rust(home("ext-rust-reads-node"), [{ op: "printed", keys: extKeys }]), printed);

console.log(differences ? `${differences} different` : "0 different");
process.exitCode = differences ? 1 : 0;
