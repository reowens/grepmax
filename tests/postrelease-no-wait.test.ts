import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";

const script = path.resolve("scripts/postrelease.sh");

function run(args: string[] = [], failure = "") {
  const directory = fs.mkdtempSync(
    path.join(os.tmpdir(), "gmax-release-hook-"),
  );
  const log = path.join(directory, "commands");
  try {
    const dist = path.join(directory, "lib/node_modules/grepmax/dist");
    fs.mkdirSync(dist, { recursive: true });
    fs.writeFileSync(
      path.join(dist, "gmax"),
      `#!/bin/sh
echo "$1" >> "$RELEASE_TEST_LOG"
case "$1" in
  --version) echo "$npm_package_version" ;;
  --service-start-allowed) [ "$GMAX_NO_AUTOSTART" = 1 ] && exit 1; echo allowed ;;
  *) exit 2 ;;
esac
`,
      { mode: 0o755 },
    );
    for (const command of ["git", "npm", "gh", "gmax"]) {
      fs.writeFileSync(
        path.join(directory, command),
        `#!/bin/sh
if [ "${command}" = npm ]; then
  echo "npm $1" >> "$RELEASE_TEST_LOG"
  if [ "$1" = prefix ]; then echo "$HOME"; exit 0; fi
else
  echo '${command}' >> "$RELEASE_TEST_LOG"
fi
[ "$RELEASE_TEST_FAIL" != '${command}' ]
`,
        { mode: 0o755 },
      );
    }
    // Without this, a host whose daemon is the gmax.service user unit hands the
    // install to that unit's real npm, outside the stubs above.
    fs.writeFileSync(path.join(directory, "systemctl"), "#!/bin/sh\nexit 1\n", {
      mode: 0o755,
    });
    const result = spawnSync("/bin/bash", [script, ...args], {
      env: {
        ...process.env,
        HOME: directory,
        PATH: `${directory}:${process.env.PATH}`,
        npm_package_version: "0.26.85",
        GMAX_NO_AUTOSTART: "1",
        RELEASE_TEST_LOG: log,
        RELEASE_TEST_FAIL: failure,
      },
      timeout: 5000,
      encoding: "utf8",
    });
    return {
      result,
      commands: fs.existsSync(log)
        ? fs.readFileSync(log, "utf8").trim().split("\n")
        : [],
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

describe("release hook does not wait on publication", () => {
  it("pushes and returns without querying CI or installing", () => {
    const { result, commands } = run();
    expect(result.status).toBe(0);
    expect(commands).toEqual(["git", "git"]);
    expect(result.stdout).toContain(
      "publication uses GitHub trusted publishing",
    );
  });

  it("surfaces a push failure immediately", () => {
    const { result, commands } = run([], "git");
    expect(result.status).not.toBe(0);
    expect(commands).toEqual(["git"]);
  });

  it("attempts an explicit installation once and preserves quarantine", () => {
    const { result, commands } = run(["--install"]);
    expect(result.status).toBe(0);
    expect(commands).toEqual([
      "npm prefix",
      "npm pack",
      "npm install",
      "--version",
      "--service-start-allowed",
    ]);
    expect(result.stdout).toContain("skipping daemon restart");
  });

  it("surfaces an unavailable package without retries or handover", () => {
    const { result, commands } = run(["--install"], "npm");
    expect(result.status).not.toBe(0);
    expect(commands).toEqual(["npm prefix", "npm pack"]);
  });

  it("rejects unknown arguments without side effects", () => {
    const { result, commands } = run(["--unknown"]);
    expect(result.status).toBe(2);
    expect(commands).toEqual([]);
  });
});
