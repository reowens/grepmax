import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { open } from "lmdb";
import { expect, it } from "vitest";

const long = `/w/${"r".repeat(70)}`;

// Runs `body` against the watcher store of `home` in a child process, since
// the store's path is fixed when the module loads. `flush` resolves once
// every earlier put and remove is committed. Prints `out` as JSON.
function inChild(home: string, body: string): Record<string, unknown> {
  const script = `
const s = await import(${JSON.stringify(resolve("src/lib/utils/watcher-store.ts"))});
const flush = () => s.unregisterDaemon();
const out = {};
${body}
await flush();
console.log(JSON.stringify(out));
`;
  const run = spawnSync(
    resolve("node_modules/.bin/tsx"),
    ["--input-type=module", "-e", script],
    {
      env: { ...process.env, HOME: home, GMAX_HOME: home },
      encoding: "utf8",
      timeout: 60_000,
    },
  );
  expect(run.status, run.stderr).toBe(0);
  return JSON.parse(run.stdout.trim().split("\n").pop() ?? "{}");
}

const storePath = (home: string) => join(home, "cache", "watchers.lmdb");

function storedKeys(home: string): unknown[] {
  const db = open({ path: storePath(home), compression: true, readOnly: true });
  try {
    return [...db.getKeys()];
  } finally {
    db.close();
  }
}

it("round-trips long project roots with characters 0 to 4", () => {
  const home = mkdtempSync(join(tmpdir(), "gmax-watcher-keys-"));
  const roots = [
    `${long}\x00a`,
    `${long}\x01b`,
    `${long}\x02c`,
    `${long}\x04d`,
    `\x01${"s".repeat(70)}`,
  ];
  try {
    const out = inChild(
      home,
      `
const roots = ${JSON.stringify(roots)};
for (const projectRoot of roots)
  s.registerWatcher({ pid: process.pid, projectRoot, startTime: 1 });
await flush();
out.found = roots.map((r) => s.getWatcherForProject(r)?.projectRoot ?? null);
out.listed = s.listWatchers().map((w) => w.projectRoot);
out.covering = s.getWatcherCoveringPath(roots[1] + "/src")?.projectRoot ?? null;
// The first entry of the pid in key order, the root starting with a 1.
s.updateWatcherStatus(process.pid, "degraded");
await flush();
s.heartbeat(process.pid);
await flush();
out.status = s.getWatcherForProject(roots[4])?.status ?? null;
s.unregisterWatcher(process.pid);
s.unregisterWatcherByRoot(roots[1]);
await flush();
out.left = s.listWatchers({ includeStale: true }).map((w) => w.projectRoot);
`,
    );
    expect(out.found).toEqual(roots);
    expect(new Set(out.listed as string[])).toEqual(new Set(roots));
    expect(out.covering).toBe(roots[1]);
    expect(out.status).toBe("degraded");
    // unregisterWatcher takes the first entry in key order, the root
    // starting with a 1; the other went by root.
    const left = new Set([roots[0], roots[2], roots[3]]);
    expect(new Set(out.left as string[])).toEqual(left);
    // Every key reads back as the root it was written for.
    expect(new Set(storedKeys(home))).toEqual(left);
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});

it("reads a long root an older gmax wrote unescaped and moves or drops its key", () => {
  const home = mkdtempSync(join(tmpdir(), "gmax-watcher-legacy-"));
  const one = `${long}\x01b`;
  const two = `${long}\x02c`;
  const four = `${long}\x04d`;
  const dead = `${long}\x01dead`;
  const entry = (projectRoot: string, pid: number) => ({
    pid,
    projectRoot,
    startTime: 1,
    status: "watching",
    lastHeartbeat: Date.now(),
  });
  try {
    // lmdb-js as the watcher store opened it before: the long root is
    // written as is, so 1 and 2 read back as arrays and 4 is dropped.
    const writer = open({ path: storePath(home), compression: true });
    try {
      writer.putSync(one, entry(one, process.pid));
      writer.putSync(two, entry(two, process.pid));
      writer.putSync(four, entry(four, process.pid));
      writer.putSync(dead, entry(dead, 999_999_999));
    } finally {
      writer.close();
    }
    expect(storedKeys(home).filter((k) => typeof k === "string")).toEqual([
      `${long}d`,
    ]);
    const out = inChild(
      home,
      `
const parent = ${process.pid};
const [one, two, four, dead] = ${JSON.stringify([one, two, four, dead])};
out.found = [one, two, four].map((r) => s.getWatcherForProject(r)?.projectRoot ?? null);
out.listed = s.listWatchers().map((w) => w.projectRoot);
await flush();
out.covering = s.getWatcherCoveringPath(two + "/src")?.projectRoot ?? null;
s.heartbeat(parent);
await flush();
out.afterHeartbeat = s.getWatcherForProject(one)?.projectRoot ?? null;
s.unregisterWatcherByRoot(four);
// A 4 before a 0 to 4 could be another root's new key, so that root's
// unescaped form is left alone.
const other = one.slice(0, -1) + "x";
s.registerWatcher({ pid: process.pid, projectRoot: other, startTime: 1 });
s.unregisterWatcherByRoot(one.slice(0, -2) + "\\x04\\x01x");
await flush();
out.other = s.getWatcherForProject(other)?.projectRoot ?? null;
`,
    );
    expect(out.found).toEqual([one, two, four]);
    expect(new Set(out.listed as string[])).toEqual(new Set([one, two, four]));
    expect(out.covering).toBe(two);
    expect(out.afterHeartbeat).toBe(one);
    const other = `${long}\x01x`;
    expect(out.other).toBe(other);
    // The heartbeat moved 1 and 2 to their escaped keys, the dead entry was
    // pruned, 4 was removed by root: no unescaped key is left.
    expect(new Set(storedKeys(home))).toEqual(new Set([one, two, other]));
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
