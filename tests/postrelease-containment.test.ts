import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

const source = fs.readFileSync(path.resolve("scripts/postrelease.sh"), "utf8");
const probe = source.match(/^daemon_start_denied\(\) \{\n[\s\S]*?^\}/m)?.[0];
if (!probe) throw new Error("Release quarantine probe is missing");
const bin = process.env.GMAX_BIN || path.resolve("dist/gmax");

describe("release handoff preserves quarantine", () => {
  let home: string;
  beforeEach(() => {
    home = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-handover-"));
    fs.mkdirSync(path.join(home, ".gmax"));
    fs.mkdirSync(path.join(home, "secondary"));
  });
  afterEach(() => fs.rmSync(home, { recursive: true, force: true }));

  function denied(env: Record<string, string> = {}, cli = bin) {
    const result = spawnSync("/bin/bash", ["-c", probe + "\ndaemon_start_denied"], {
      env: {
        HOME: home,
        PATH: "/usr/bin:/bin",
        GMAX_HOME: path.join(home, "secondary"),
        SERVICE_CLI: cli,
        ...env,
      },
      timeout: 5000,
    });
    expect(result.error).toBeUndefined();
    expect([0, 1]).toContain(result.status);
    return result.status === 0;
  }

  it("permits handoff only when every marker is absent", () => {
    expect(denied()).toBe(false);
  });
  it.each(["autostart-disabled", "safety-stop.json"])(
    "honors machine-wide %s with a custom store",
    (name) => {
      fs.writeFileSync(path.join(home, ".gmax", name), "");
      expect(denied()).toBe(true);
    },
  );
  it("honors the custom store marker", () => {
    fs.writeFileSync(path.join(home, "secondary", "autostart-disabled"), "");
    expect(denied()).toBe(true);
  });
  it("honors the environment kill switch", () => {
    expect(denied({ GMAX_NO_AUTOSTART: "1" })).toBe(true);
  });
  it("refuses handoff when the marker directory cannot be inspected", () => {
    const dir = path.join(home, "secondary");
    fs.rmdirSync(dir);
    fs.symlinkSync(dir, dir);
    expect(denied()).toBe(true);
  });
  it.each(["echo allowed; exit 1", "echo unknown", "exit 0"])(
    "requires explicit native approval for %s",
    (command) => {
      const cli = path.join(home, "probe");
      fs.writeFileSync(cli, "#!/bin/sh\n" + command + "\n", { mode: 0o700 });
      expect(denied({}, cli)).toBe(true);
    },
  );
});
