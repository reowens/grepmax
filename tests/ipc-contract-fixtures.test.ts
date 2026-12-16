import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";

// Opt-in: the recording starts a real daemon with worker processes and the
// small ONNX embedding models (needs ~/.gmax/models and ~/.gmax/grammars),
// which the default suite never does. Set GMAX_TS_REFERENCE to the prebuilt
// pin and run through the compatibility overlay.
//   GMAX_TEST_IPC_FIXTURES=1 pnpm test tests/ipc-contract-fixtures.test.ts
const enabled = process.env.GMAX_TEST_IPC_FIXTURES === "1";

const ROOT = path.resolve(__dirname, "..");
const FIXTURES = path.join(ROOT, "tests", "fixtures", "ipc-contract");
const RECORD = "node --import tsx scripts/record-ipc-fixtures.ts";

function listJson(dir: string, base = dir): string[] {
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .flatMap((entry) => {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) return listJson(full, base);
      return entry.name.endsWith(".json") ? [path.relative(base, full)] : [];
    })
    .sort();
}

describe.skipIf(!enabled)("IPC contract fixtures", () => {
  it("a fresh recording matches the saved fixtures", () => {
    const out = fs.mkdtempSync(path.join(os.tmpdir(), "gmax-ipc-check-"));
    try {
      const run = spawnSync(
        process.execPath,
        ["--import", "tsx", "scripts/record-ipc-fixtures.ts", "--out", out],
        { cwd: ROOT, encoding: "utf8", timeout: 280_000 },
      );
      expect(run.status, `${run.stdout}\n${run.stderr}`).toBe(0);

      const expected = listJson(FIXTURES);
      const actual = listJson(out);
      expect(
        actual,
        `The recorded command set changed. Compare the output of \`${RECORD}\` with the historical fixtures.`,
      ).toEqual(expected);

      const changed = expected.filter(
        (file) =>
          fs.readFileSync(path.join(out, file), "utf8") !==
          fs.readFileSync(path.join(FIXTURES, file), "utf8"),
      );
      for (const file of changed) {
        expect(
          JSON.parse(fs.readFileSync(path.join(out, file), "utf8")),
          `${file} changed. Check \`${RECORD}\` against the pin and document intended protocol changes separately.`,
        ).toEqual(
          JSON.parse(fs.readFileSync(path.join(FIXTURES, file), "utf8")),
        );
      }
      expect(changed).toEqual([]);
    } finally {
      fs.rmSync(out, { recursive: true, force: true });
    }
  }, 300_000);
});
