import * as childProcess from "node:child_process";
import { createHash } from "node:crypto";
import { EventEmitter } from "node:events";
import {
  mkdir,
  mkdtemp,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";

// vitest 5.1.2 cannot spy on a Node built-in's namespace export, so execFile is
// a pass-through mock that a test can override and reset.
vi.mock("node:child_process", async (importOriginal) => {
  const actual = await importOriginal<typeof import("node:child_process")>();
  return { ...actual, execFile: vi.fn(actual.execFile) };
});

import { resolveEmbeddingGeneration } from "../src/lib/index/embedding-generation";
import {
  type PreparedEmbeddingFile,
  type PreparedEmbeddingManifest,
  preparedEmbeddingDigests,
  validatePreparedEmbeddingManifest,
  verifyPreparedEmbeddingArtifacts,
} from "../src/lib/workers/remote-embedding-artifacts";

const hash = (text: string) => createHash("sha256").update(text).digest("hex");
async function fixture() {
  const root = await realpath(
    await mkdtemp(path.join(tmpdir(), "gmax-artifact-fixture-")),
  );
  const roots = {
    models: path.join(root, "models"),
    runtime: path.join(root, "runtime"),
  };
  const generation = resolveEmbeddingGeneration({ modelTier: "small" });
  const files = async (
    base: string,
    names: string[],
  ): Promise<PreparedEmbeddingFile[]> => {
    const entries = [];
    for (const name of names) {
      const target = path.join(base, ...name.split("/"));
      await mkdir(path.dirname(target), { recursive: true });
      const content = `fake fixture bytes: ${name}`;
      await writeFile(target, content);
      entries.push({
        path: name,
        bytes: Buffer.byteLength(content),
        sha256: hash(content),
      });
    }
    return entries;
  };
  const manifest: PreparedEmbeddingManifest = {
    schemaVersion: 1,
    generationFingerprint: generation.fingerprint,
    colbertDim: 48,
    policy: {
      cache: "read-only",
      downloads: "forbidden",
      preprocessing: "gmax-onnx-hybrid-v1",
    },
    models: await files(roots.models, [
      ...[generation.onnxModel, generation.colbertModel].flatMap((model) =>
        ["tokenizer.json", "tokenizer_config.json", "config.json"].map(
          (name) => `${model}/${name}`,
        ),
      ),
      `${generation.onnxModel}/onnx/model_quantized.onnx`,
      `${generation.onnxModel}/onnx/model.onnx`,
      `${generation.colbertModel}/onnx/model_int8.onnx`,
    ]),
    runtime: {
      platform: process.platform,
      architecture: process.arch,
      nodeVersion: process.versions.node,
      commit: "a".repeat(40),
      files: await files(roots.runtime, [
        "package.json",
        "pnpm-lock.yaml",
        "src/config.ts",
        "src/lib/workers/colbert-tokenizer.ts",
        "src/lib/workers/embeddings/granite.ts",
        "src/lib/workers/embeddings/colbert.ts",
        "src/lib/workers/remote-embedding-executor.ts",
        "src/lib/workers/remote-embedding-artifacts.ts",
        "src/lib/workers/remote-embedding/protocol.ts",
        "src/lib/index/embedding-generation.ts",
        "node_modules/onnxruntime-node/package.json",
        "node_modules/@huggingface/transformers/package.json",
      ]),
    },
  };
  const identity = () => ({
    generation,
    colbertDim: 48,
    ...preparedEmbeddingDigests(manifest),
  });
  return {
    root,
    roots,
    generation,
    manifest,
    identity,
    cleanup: () => rm(root, { recursive: true, force: true }),
  };
}

describe("prepared embedding artifact verifier, fake file bytes only", () => {
  it("binds Metal to arm64 macOS, the dense backend, and the prepared interpreter", async () => {
    const f = await fixture();
    try {
      const metal: PreparedEmbeddingManifest = {
        ...f.manifest,
        runtime: {
          ...f.manifest.runtime,
          platform: "darwin",
          architecture: "arm64",
        },
        policy: { ...f.manifest.policy, preprocessing: "gmax-mlx-hybrid-v1" },
      };
      const cpu = preparedEmbeddingDigests({
        ...metal,
        policy: f.manifest.policy,
      });
      const gpu = preparedEmbeddingDigests(metal);
      expect(gpu.artifactDigest).not.toBe(cpu.artifactDigest);
      expect(gpu.runtimeDigest).not.toBe(cpu.runtimeDigest);
      expect(() =>
        validatePreparedEmbeddingManifest({
          ...metal,
          runtime: { ...metal.runtime, platform: "linux" },
        }),
      ).toThrow("contract");
      const { verifyMetalPython } = await import(
        "../src/lib/workers/remote-embedding/metal-granite"
      );
      const file = path.join(f.root, "interpreter");
      const dir = path.join(f.roots.runtime, ".gmax-mlx");
      await mkdir(dir);
      await writeFile(file, "fixture");
      await writeFile(
        path.join(dir, "python.json"),
        JSON.stringify({ path: file, sha256: hash("fixture") }),
      );
      expect(await verifyMetalPython(f.roots.runtime)).toBe(file);
      await writeFile(file, "changed");
      await expect(verifyMetalPython(f.roots.runtime)).rejects.toThrow(
        "changed",
      );
    } finally {
      await f.cleanup();
    }
  });

  it("sends one dense batch to its owned helper and waits for close on cancellation", async () => {
    const f = await fixture();
    try {
      const { metalGranite } = await import(
        "../src/lib/workers/remote-embedding/metal-granite"
      );
      const file = path.join(f.root, "python");
      const dir = path.join(f.roots.runtime, ".gmax-mlx");
      await mkdir(dir);
      await writeFile(file, "fixture");
      await writeFile(
        path.join(dir, "python.json"),
        JSON.stringify({ path: file, sha256: hash("fixture") }),
      );
      const controller = new AbortController();
      const dense = metalGranite(f.roots, f.identity(), controller.signal);
      const reply = {
        model: f.generation.mlxModel,
        dim: f.generation.vectorDim,
        vectors: [
          Array.from({ length: f.generation.vectorDim }, (_, i) =>
            Number(i === 0),
          ),
        ],
      };
      let cancelled = false;
      let release: () => void = () => {};
      let announce: () => void = () => {};
      const started = new Promise<void>((resolve) => {
        announce = resolve;
      });
      const realExecFile = (
        await vi.importActual<typeof import("node:child_process")>(
          "node:child_process",
        )
      ).execFile;
      const exec = vi.mocked(childProcess.execFile).mockImplementation(((
        bin: string,
        args: string[],
        options: { env: NodeJS.ProcessEnv },
        callback: (error: Error | null, stdout: string) => void,
      ) => {
        expect(bin).toBe(file);
        expect(args.slice(0, 3)).toEqual(["-I", "-B", "-S"]);
        expect(options.env.HF_HUB_OFFLINE).toBe("1");
        const child = Object.assign(new EventEmitter(), {
          stdin: new PassThrough(),
          kill: vi.fn(() => true),
        });
        child.stdin.on("data", (bytes) => {
          expect(JSON.parse(bytes.toString())).toEqual(["example"]);
          release = () => {
            callback(null, JSON.stringify(reply));
            child.emit("close");
          };
          if (cancelled) announce();
          else queueMicrotask(release);
        });
        return child;
      }) as unknown as typeof childProcess.execFile);
      try {
        const output = await dense.runBatch(["example"]);
        expect(output[0]).toBeInstanceOf(Float32Array);
        expect(output[0][0]).toBe(1);
        cancelled = true;
        let settled = false;
        const interrupted = dense.runBatch(["example"]).finally(() => {
          settled = true;
        });
        await started;
        controller.abort(new Error("Stop this job"));
        await Promise.resolve();
        expect(settled).toBe(false);
        release();
        await expect(interrupted).rejects.toThrow("Stop this job");
      } finally {
        exec.mockImplementation(realExecFile);
      }
    } finally {
      await f.cleanup();
    }
  });

  it("binds complete inventories and selects Granite q4 before the float model", async () => {
    const f = await fixture();
    try {
      const result = await verifyPreparedEmbeddingArtifacts(
        f.manifest,
        f.identity(),
        f.roots,
      );
      expect(result.graniteModelPath).toBe(
        path.join(
          f.roots.models,
          f.generation.onnxModel,
          "onnx/model_quantized.onnx",
        ),
      );
      const previous = f.identity().runtimeDigest;
      f.manifest.runtime.commit = "b".repeat(40);
      expect(f.identity().runtimeDigest).not.toBe(previous);
    } finally {
      await f.cleanup();
    }
  });

  it("rejects changed tokenizer bytes and unrelated unlisted model files", async () => {
    const f = await fixture();
    try {
      const file = path.join(
        f.roots.models,
        f.generation.onnxModel,
        "tokenizer.json",
      );
      await writeFile(file, "altered tokenizer");
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), f.roots),
      ).rejects.toThrow();
      await writeFile(
        file,
        `fake fixture bytes: ${f.generation.onnxModel}/tokenizer.json`,
      );
      await writeFile(
        path.join(f.roots.models, "unlisted-model.onnx"),
        "not admitted",
      );
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), f.roots),
      ).rejects.toThrow("unlisted");
    } finally {
      await f.cleanup();
    }
  });

  it("requires the int8 dense file even when a float model is listed", async () => {
    const f = await fixture();
    try {
      f.manifest.models = f.manifest.models.filter(
        (file) => !file.path.endsWith("model_quantized.onnx"),
      );
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), f.roots),
      ).rejects.toThrow("required ONNX artifact absent");
    } finally {
      await f.cleanup();
    }
  });

  it("rejects model/cache symlinks without following their contents", async () => {
    const f = await fixture();
    try {
      const model = path.join(
        f.roots.models,
        f.generation.onnxModel,
        "onnx/model_quantized.onnx",
      );
      await rm(model);
      await symlink(
        path.join(f.roots.models, f.generation.onnxModel, "onnx/model.onnx"),
        model,
      );
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), f.roots),
      ).rejects.toThrow("symlink");
    } finally {
      await f.cleanup();
    }
  });

  it("refuses digest mismatch, omitted tokenizer and download/write policy", async () => {
    const f = await fixture();
    try {
      await expect(
        verifyPreparedEmbeddingArtifacts(
          f.manifest,
          { ...f.identity(), artifactDigest: "c".repeat(64) },
          f.roots,
        ),
      ).rejects.toThrow("identity");
      f.manifest.models = f.manifest.models.filter(
        (file) => !file.path.endsWith("tokenizer.json"),
      );
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), f.roots),
      ).rejects.toThrow("tokenizer");
      expect(() =>
        validatePreparedEmbeddingManifest({
          ...f.manifest,
          policy: { ...f.manifest.policy, downloads: "allowed" },
        }),
      ).toThrow();
      expect(() =>
        validatePreparedEmbeddingManifest({
          ...f.manifest,
          models: [{ path: "../outside", bytes: 0, sha256: hash("") }],
        }),
      ).toThrow("unsafe");
    } finally {
      await f.cleanup();
    }
  });

  it("binds pnpm aliases to a fully hashed dependency closure without flattening", async () => {
    const f = await fixture();
    const dependencies = path.join(f.root, "dependencies");
    try {
      await mkdir(dependencies);
      const moved = f.manifest.runtime.files.filter((file) =>
        file.path.startsWith("node_modules/"),
      );
      f.manifest.runtime.files = f.manifest.runtime.files.filter(
        (file) => !file.path.startsWith("node_modules/"),
      );
      f.manifest.runtime.dependencyFiles = [];
      f.manifest.runtime.links = [
        { path: "runtime/node_modules", target: "dependencies" },
      ];
      for (const file of moved) {
        const name = file.path.slice("node_modules/".length);
        const physical = `.pnpm/prepared/node_modules/${name}`;
        await mkdir(path.dirname(path.join(dependencies, physical)), {
          recursive: true,
        });
        await writeFile(
          path.join(dependencies, physical),
          `fake fixture bytes: ${file.path}`,
        );
        f.manifest.runtime.dependencyFiles.push({ ...file, path: physical });
        const alias = path.dirname(name),
          target = `.pnpm/prepared/node_modules/${alias}`;
        await mkdir(path.dirname(path.join(dependencies, alias)), {
          recursive: true,
        });
        await symlink(
          path.join(dependencies, target),
          path.join(dependencies, alias),
          "junction",
        );
        f.manifest.runtime.links.push({
          path: `dependencies/${alias}`,
          target: `dependencies/${target}`,
        });
      }
      await rm(path.join(f.roots.runtime, "node_modules"), { recursive: true });
      await symlink(
        dependencies,
        path.join(f.roots.runtime, "node_modules"),
        "junction",
      );
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), {
          ...f.roots,
          dependencies,
        }),
      ).resolves.toHaveProperty("graniteModelPath");
      const before = f.identity().runtimeDigest;
      f.manifest.runtime.links[0].target = "runtime";
      expect(f.identity().runtimeDigest).not.toBe(before);
      await expect(
        verifyPreparedEmbeddingArtifacts(f.manifest, f.identity(), {
          ...f.roots,
          dependencies,
        }),
      ).rejects.toThrow();
    } finally {
      await f.cleanup();
    }
  });
});
