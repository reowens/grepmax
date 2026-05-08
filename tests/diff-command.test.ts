import type { Command } from "commander";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { diff } from "../src/commands/diff";

describe("diff command (deprecated)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    (diff as Command).exitOverride();
    process.exitCode = 0;
  });

  it("prints deprecation hint to stderr and sets exit code 1", async () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    await (diff as Command).parseAsync([], { from: "user" });
    const output = errSpy.mock.calls.map((c) => c[0]).join("\n");
    expect(output).toContain("deprecated");
    expect(output).toContain("gmax log");
    expect(process.exitCode).toBe(1);
    errSpy.mockRestore();
  });

  it("ignores ref argument and still exits with deprecation hint", async () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    await (diff as Command).parseAsync(["HEAD~5"], { from: "user" });
    expect(errSpy).toHaveBeenCalled();
    expect(process.exitCode).toBe(1);
    errSpy.mockRestore();
  });

  it("tolerates legacy flags (--query, --agent) without crashing", async () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    await (diff as Command).parseAsync(["--query", "auth", "--agent"], {
      from: "user",
    });
    expect(errSpy).toHaveBeenCalled();
    expect(process.exitCode).toBe(1);
    errSpy.mockRestore();
  });
});
