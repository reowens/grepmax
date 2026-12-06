import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, realpath } from "node:fs/promises";
import path from "node:path";
import { validateMlxEmbeddingResponse } from "../embeddings/mlx-client";
import type { PreparedEmbeddingIdentity } from "./protocol";

export async function verifyMetalPython(runtime: string) {
  const record = JSON.parse(
    await readFile(path.join(runtime, ".gmax-mlx/python.json"), "utf8"),
  );
  const python = record.path;
  if (
    typeof python !== "string" ||
    !path.isAbsolute(python) ||
    (await realpath(python)) !== python
  )
    throw new Error("Invalid prepared Python path");
  const actual = createHash("sha256")
    .update(await readFile(python))
    .digest("hex");
  if (record.sha256 !== actual)
    throw new Error("Prepared MLX interpreter changed");
  return python;
}

// Each fixed job calls Granite once and waits for its owned process to close.
export function metalGranite(
  roots: { models: string; runtime: string },
  { generation }: PreparedEmbeddingIdentity,
  signal?: AbortSignal,
) {
  return {
    async runBatch(texts: string[]): Promise<Float32Array[]> {
      const python = await verifyMetalPython(roots.runtime);
      signal?.throwIfAborted();
      const args = [
        "-I",
        "-B",
        "-S",
        path.join(roots.runtime, "scripts/metal-granite-job.py"),
        path.join(roots.models, generation.mlxModel),
      ];
      const stdout = await new Promise<string>((resolve, reject) => {
        let failure: Error | null = null;
        let output = "";
        const child = execFile(
          python,
          args,
          {
            maxBuffer: 1024 * 1024,
            encoding: "utf8",
            env: {
              PATH: "/usr/bin:/bin",
              HOME: process.env.HOME,
              HF_HUB_OFFLINE: "1",
              TRANSFORMERS_OFFLINE: "1",
              GMAX_HF_OFFLINE: "1",
              MLX_EMBED_MODEL: generation.mlxModel,
            },
          },
          (error, text) => {
            failure ??= error;
            output = text;
          },
        );
        const stop = () => {
          child.kill("SIGTERM");
        };
        child.stdin?.on("error", (error) => {
          failure = error;
          stop();
        });
        child.once("close", () => {
          signal?.removeEventListener("abort", stop);
          if (signal?.aborted || failure) reject(signal?.reason ?? failure);
          else resolve(output);
        });
        signal?.addEventListener("abort", stop, { once: true });
        if (signal?.aborted) stop();
        else child.stdin?.end(JSON.stringify(texts));
      });
      const reply: unknown = JSON.parse(stdout);
      if (
        !validateMlxEmbeddingResponse(
          reply,
          texts.length,
          generation.mlxModel,
          generation.vectorDim,
        )
      )
        throw new Error("Invalid Metal Granite output");
      return reply.vectors.map((row) => Float32Array.from(row));
    },
    async dispose() {},
  };
}
