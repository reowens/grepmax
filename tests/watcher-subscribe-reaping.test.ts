import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { subscribeWithNativeExclusions } from "../src/lib/index/watcher-ignore";

const roots: string[] = [];
afterEach(() => {
  for (const root of roots.splice(0))
    fs.rmSync(root, { recursive: true, force: true });
});

function zombieChildren(): string[] {
  const zombies: string[] = [];
  for (const task of fs.readdirSync("/proc/self/task")) {
    const children = fs
      .readFileSync(`/proc/self/task/${task}/children`, "utf8")
      .trim();
    for (const pid of children ? children.split(/\s+/) : []) {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      if (/\) Z /.test(stat))
        zombies.push(stat.slice(0, stat.indexOf(")") + 1));
    }
  }
  return zombies;
}

describe("native subscriptions on Linux", () => {
  it.skipIf(process.platform !== "linux")(
    "leaves no unreaped child after repeated subscribe and unsubscribe",
    async () => {
      const root = fs.realpathSync(
        fs.mkdtempSync(path.join(os.tmpdir(), "gmax-subscribe-reaping-")),
      );
      roots.push(root);
      const before = zombieChildren();
      for (let i = 0; i < 3; i++) {
        const { subscription } = await subscribeWithNativeExclusions(
          root,
          () => {},
        );
        await subscription.unsubscribe();
      }
      expect(zombieChildren()).toEqual(before);
    },
  );
});
