import { EventEmitter } from "node:events";
import { afterEach, expect, it, vi } from "vitest";
import type { Daemon } from "../src/lib/daemon/daemon";
import { handleCommand } from "../src/lib/daemon/ipc-handler";

afterEach(() => {
  vi.restoreAllMocks();
});

it("a shutdown over the socket exits the process once shutdown finishes", async () => {
  vi.spyOn(console, "log").mockImplementation(() => {});
  const exitSpy = vi
    .spyOn(process, "exit")
    .mockImplementation((() => {}) as never);
  const shutdown = vi.fn().mockResolvedValue(undefined);
  const daemon = {
    isReady: () => true,
    operationStatus: () => "open",
    shutdown,
  } as unknown as Daemon;

  const reply = await handleCommand(
    daemon,
    { cmd: "shutdown", reason: "test" },
    new EventEmitter() as any,
  );

  expect(reply).toEqual({ ok: true });
  await new Promise((r) => setImmediate(r));
  await Promise.resolve();
  await Promise.resolve();
  expect(shutdown).toHaveBeenCalledOnce();
  expect(exitSpy).toHaveBeenCalledWith(0);
});
