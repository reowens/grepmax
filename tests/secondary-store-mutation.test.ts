import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const QUARANTINED = "store mutations are quarantined while daemon autostart is disabled";

describe("a secondary store's own autostart-off", () => {
  const saved = { ...process.env };
  let dir: string;

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-secondary-"));
    process.env.HOME = dir;
    process.env.GMAX_HOME = path.join(dir, "store");
    fs.mkdirSync(process.env.GMAX_HOME, { recursive: true });
    delete process.env.GMAX_NO_AUTOSTART;
    delete process.env.GMAX_SECONDARY_STORE;
    vi.resetModules();
  });

  afterEach(() => {
    process.env = { ...saved };
    fs.rmSync(dir, { recursive: true, force: true });
  });

  async function reason() {
    const { storeMutationDeniedReason } = await import("../src/lib/store/maintenance-policy");
    return storeMutationDeniedReason();
  }

  it("allows writes when the secondary store turned autostart off itself", async () => {
    process.env.GMAX_NO_AUTOSTART = "1";
    process.env.GMAX_SECONDARY_STORE = "1";
    expect(await reason()).toBeNull();
  });

  it("still refuses GMAX_NO_AUTOSTART outside a secondary store", async () => {
    process.env.GMAX_NO_AUTOSTART = "1";
    expect(await reason()).toBe(QUARANTINED);
  });

  it("lets a secondary store start in-process work but never a daemon", async () => {
    process.env.GMAX_NO_AUTOSTART = "1";
    process.env.GMAX_SECONDARY_STORE = "1";
    const { daemonStartDeniedReason, isAutostartDisabled } = await import("../src/lib/utils/autostart");
    expect(daemonStartDeniedReason()).toBeNull();
    expect(isAutostartDisabled()).toBe(true);
    const { spawnDaemon } = await import("../src/lib/utils/daemon-launcher");
    expect(await spawnDaemon()).toBeNull();
  });

  it("still refuses an autostart-disabled marker in a secondary store", async () => {
    process.env.GMAX_NO_AUTOSTART = "1";
    process.env.GMAX_SECONDARY_STORE = "1";
    fs.writeFileSync(path.join(process.env.GMAX_HOME as string, "autostart-disabled"), "");
    expect(await reason()).toBe(QUARANTINED);
  });
});
