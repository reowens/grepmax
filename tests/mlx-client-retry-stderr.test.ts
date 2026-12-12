import { afterEach, expect, it, vi } from "vitest";

afterEach(() => {
  vi.restoreAllMocks();
  delete process.env.MLX_EMBED_PORT;
});

// Inside `gmax mcp` stdout is the JSON-RPC stream, and a worker forked with
// inherited stdio writes to it directly: the cold-start lines go to stderr.
it("writes the cold-start retry lines to stderr, never stdout", async () => {
  process.env.MLX_EMBED_PORT = "1";
  vi.resetModules();
  const { isMlxUp } = await import(
    "../src/lib/workers/embeddings/mlx-client"
  );
  const log = vi.spyOn(console, "log").mockImplementation(() => {});
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

  expect(await isMlxUp("fixture/model")).toBe(false);

  expect(log).not.toHaveBeenCalled();
  expect(warn.mock.calls.map((c) => c[0])).toEqual([
    "[mlx] Embed server not ready, retrying in 3s...",
    "[mlx] Embed server not available after retry",
  ]);
}, 15_000);
