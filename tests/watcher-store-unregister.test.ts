import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { open } from "lmdb";
import { expect, it } from "vitest";

// A process that exits as soon as shutdown resolves, as `gmax watch` does.
const child = `
const store = await import(${JSON.stringify(resolve("src/lib/utils/watcher-store.ts"))});
store.registerDaemon(process.pid);
await new Promise((r) => setTimeout(r, 300));
await store.unregisterDaemon();
process.exit(0);
`;

it("unregisterDaemon resolves only once the removal is committed", () => {
  const home = mkdtempSync(join(tmpdir(), "gmax-watcher-unregister-"));
  try {
    const run = spawnSync(
      resolve("node_modules/.bin/tsx"),
      ["--input-type=module", "-e", child],
      {
        env: { ...process.env, HOME: home, GMAX_HOME: home },
        encoding: "utf8",
        timeout: 60_000,
      },
    );
    expect(run.status, run.stderr).toBe(0);
    const db = open({
      path: join(home, "cache", "watchers.lmdb"),
      compression: true,
      readOnly: true,
    });
    try {
      expect(db.get("__daemon__")).toBeUndefined();
    } finally {
      db.close();
    }
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
