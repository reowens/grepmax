// The store lease cross check: Node's StoreLease (node-lease.mts) and
// `gmaxd lease` take turns holding and contending for leases on a scratch
// store, in both directions, with the default liveness probe and real
// processes, including a kill -9 of the holder.
//
// usage: HOME=<scratch> GMAX_HOME=<scratch> node cross.mjs --gmaxd <binary>
//          --dir <scratch folder> [--out <report.json>]
import { spawn } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "../../../..");
import { reference } from "../../../../scripts/reference.cjs";
const tsx = path.join(reference().root, "node_modules/.bin/tsx");
const arg = (k) => {
  const i = process.argv.indexOf(`--${k}`);
  return i < 0 ? undefined : process.argv[i + 1];
};
const gmaxd = arg("gmaxd");
const dir = arg("dir");
if (!gmaxd || !dir || !process.env.GMAX_HOME) {
  console.error("usage: GMAX_HOME=<scratch> node cross.mjs --gmaxd <bin> --dir <scratch>");
  process.exit(2);
}
if (path.resolve(process.env.GMAX_HOME) === path.join(os.userInfo().homedir, ".gmax")) {
  console.error("cross: GMAX_HOME is the live ~/.gmax");
  process.exit(2);
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function start(side, store, opts) {
  const args = ["--store", store];
  for (const [k, v] of Object.entries(opts)) args.push(`--${k}`, String(v));
  const child =
    side === "node"
      ? spawn(tsx, [path.join(here, "node-lease.mts"), ...args], { cwd: repo })
      : spawn(gmaxd, ["lease", ...args], { cwd: repo });
  const lines = [];
  const waiters = [];
  let buf = "";
  let stderr = "";
  child.stdout.on("data", (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = JSON.parse(buf.slice(0, i));
      buf = buf.slice(i + 1);
      line.at = Date.now();
      lines.push(line);
      for (const w of waiters.splice(0)) w();
    }
  });
  child.stderr.on("data", (d) => (stderr += d));
  const exited = new Promise((r) => child.on("exit", (code, signal) => r({ code, signal })));
  const next = async (event, ms = 15_000) => {
    const deadline = Date.now() + ms;
    for (;;) {
      const hit = lines.find((l) => l.event === event || (event === "settled" && ["acquired", "refused"].includes(l.event)));
      if (hit) return hit;
      if (Date.now() > deadline) throw new Error(`${side}: no ${event} line; stderr: ${stderr}`);
      await new Promise((r) => {
        waiters.push(r);
        setTimeout(r, 100);
      });
    }
  };
  return { side, child, lines, next, exited, stderr: () => stderr };
}

const other = (s) => (s === "node" ? "rust" : "node");
let n = 0;
function freshStore() {
  const store = path.join(dir, `store-${++n}`, "lancedb");
  fs.mkdirSync(store, { recursive: true });
  return store;
}
const leaseRoot = (store) => `${path.resolve(store)}.lease`;
const results = [];
function check(name, ok, detail) {
  results.push({ name, ok: !!ok, detail });
  console.log(`${ok ? "pass" : "FAIL"} ${name}${ok ? "" : ` ${JSON.stringify(detail)}`}`);
}
function noLockLeft(name, store) {
  check(`${name}: no intent lock left`, !fs.existsSync(`${leaseRoot(store)}.lock`));
}
function ownerFileIsNodes(name, file) {
  const text = fs.readFileSync(file, "utf8");
  const mode = fs.statSync(file).mode & 0o777;
  check(`${name}: owner file is JSON.stringify + newline, mode 600`, text === `${JSON.stringify(JSON.parse(text))}\n` && mode === 0o600, { text, mode: mode.toString(8) });
}

for (const holder of ["node", "rust"]) {
  const contender = other(holder);
  const tag = `${holder} holds, ${contender} contends`;

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "shared", "hold-ms": 2500 });
    const got = await a.next("acquired");
    ownerFileIsNodes(`${tag}, shared marker`, path.join(leaseRoot(store), "readers", `${got.nonce}.json`));
    const b = start(contender, store, { mode: "exclusive", "timeout-ms": 500 });
    const r = await b.next("settled");
    check(`${tag}: exclusive refused while a shared owner lives`, r.event === "refused" && r.error === "Timed out waiting for shared store owners to close" && r.blockers?.[0]?.nonce === got.nonce, r);
    check(`${tag}: the refused exclusive left no intent`, !fs.existsSync(path.join(leaseRoot(store), "exclusive-intent")));
    check(`${tag}: refused exit 3`, (await b.exited).code === 3);
    const c = start(contender, store, { mode: "exclusive", "timeout-ms": 8000 });
    const w = await c.next("settled");
    const released = await a.next("released");
    check(`${tag}: exclusive waits, then takes the store once the reader releases`, w.event === "acquired" && w.at >= released.at, { w, released: released.at });
    await c.exited;
    noLockLeft(tag, store);
  }

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "exclusive", "hold-ms": 2500 });
    const got = await a.next("acquired");
    ownerFileIsNodes(`${tag}, intent owner`, path.join(leaseRoot(store), "exclusive-intent", "owner.json"));
    const b = start(contender, store, { mode: "shared", "timeout-ms": 500 });
    const r = await b.next("settled");
    check(`${tag}: shared refused while an exclusive owner lives`, r.event === "refused" && r.error === "Timed out waiting for exclusive store intent to clear" && r.blockers?.[0]?.nonce === got.nonce, r);
    const x = start(contender, store, { mode: "exclusive", "timeout-ms": 500 });
    const rx = await x.next("settled");
    check(`${tag}: a second exclusive refused`, rx.event === "refused" && rx.error === "Timed out waiting to acquire exclusive store intent" && rx.blockers?.[0]?.nonce === got.nonce, rx);
    const c = start(contender, store, { mode: "shared", "timeout-ms": 8000 });
    const w = await c.next("settled");
    const released = await a.next("released");
    check(`${tag}: shared waits, then reads once the exclusive owner releases`, w.event === "acquired" && w.at >= released.at, { w, released: released.at });
    await c.exited;
    noLockLeft(tag, store);
  }

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "shared", "hold-ms": 1500 });
    await a.next("acquired");
    const b = start(contender, store, { mode: "shared", "timeout-ms": 500, "hold-ms": 0 });
    const r = await b.next("settled");
    check(`${tag}: 2 readers share the store`, r.event === "acquired", r);
    await Promise.all([a.exited, b.exited]);
  }

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "exclusive", "hold-ms": 60_000 });
    const got = await a.next("acquired");
    // The owner is the process that wrote the lease (under tsx, a child of
    // the wrapper), so that pid is the one killed.
    process.kill(got.pid, "SIGKILL");
    a.child.kill("SIGKILL");
    await a.exited;
    while (fs.existsSync(`/proc/${got.pid}`)) await sleep(20);
    check(`${tag}: a killed exclusive owner leaves its intent`, fs.existsSync(path.join(leaseRoot(store), "exclusive-intent", "owner.json")));
    const b = start(contender, store, { mode: "shared", "timeout-ms": 3000 });
    const r = await b.next("settled");
    check(`${tag}: the dead exclusive owner's intent is taken over`, r.event === "acquired" && !fs.existsSync(path.join(leaseRoot(store), "exclusive-intent")), { r, dead: got.pid });
    await b.exited;
  }

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "shared", "hold-ms": 60_000 });
    const got = await a.next("acquired");
    // The owner is the process that wrote the lease (under tsx, a child of
    // the wrapper), so that pid is the one killed.
    process.kill(got.pid, "SIGKILL");
    a.child.kill("SIGKILL");
    await a.exited;
    while (fs.existsSync(`/proc/${got.pid}`)) await sleep(20);
    const marker = path.join(leaseRoot(store), "readers", `${got.nonce}.json`);
    check(`${tag}: a killed reader leaves its marker`, fs.existsSync(marker));
    const b = start(contender, store, { mode: "exclusive", "timeout-ms": 3000 });
    const r = await b.next("settled");
    check(`${tag}: the dead reader's marker is cleared and the exclusive taken`, r.event === "acquired" && !fs.existsSync(marker), r);
    await b.exited;
  }

  {
    const store = freshStore();
    const reader = start(contender, store, { mode: "shared", "hold-ms": 1500 });
    await reader.next("acquired");
    const a = start(holder, store, { mode: "shared", "hold-ms": 0, then: "upgrade", "timeout-ms": 8000 });
    await a.next("acquired");
    const up = await a.next("upgraded").catch(() => null);
    const released = await reader.next("released");
    check(`${tag}: upgrade waits for the other side's reader, then holds the store alone`, up && up.at >= released.at && up.mode === "exclusive", { up, released: released.at });
    await a.exited;
  }

  {
    const store = freshStore();
    const a = start(holder, store, { mode: "exclusive", "hold-ms": 1000, then: "downgrade", "then-hold-ms": 2500 });
    await a.next("acquired");
    const b = start(contender, store, { mode: "shared", "timeout-ms": 8000 });
    const r = await b.next("settled");
    const down = await a.next("downgraded");
    const released = await a.next("released");
    check(`${tag}: a downgrade lets the other side read while it still reads`, r.event === "acquired" && r.at >= down.at && r.at < released.at, { r, down: down.at, released: released.at });
    await b.exited;
    noLockLeft(tag, store);
  }
}

const failed = results.filter((r) => !r.ok);
console.log(`${results.length - failed.length} of ${results.length} checks pass`);
if (arg("out")) fs.writeFileSync(arg("out"), `${JSON.stringify({ results }, null, 2)}\n`);
process.exit(failed.length ? 1 : 0);
