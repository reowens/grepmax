import { describe, expect, it } from "vitest";
import { CONFIG, MODEL_IDS, MODEL_TIERS } from "../src/config";
import {
  canMigrateInPlace,
  compareEmbeddingGeneration,
  computeEmbeddingFingerprint,
  embeddingGenerationMark,
  isOnnxFallbackCompatible,
  parseEmbeddingGeneration,
  resolveEmbeddingGeneration,
} from "../src/lib/index/embedding-generation";

describe("resolveEmbeddingGeneration", () => {
  it("resolves and freezes the canonical tier identity", () => {
    const generation = resolveEmbeddingGeneration({ modelTier: "small" });

    expect(generation).toMatchObject({
      tier: "small",
      vectorDim: MODEL_TIERS.small.vectorDim,
      onnxModel: MODEL_TIERS.small.onnxModel,
      mlxModel: MODEL_TIERS.small.mlxModel,
      colbertModel: MODEL_IDS.colbert,
      fingerprint: expect.stringMatching(/^[a-f0-9]{64}$/),
    });
    expect(Object.isFrozen(generation)).toBe(true);
  });

  it("is deterministic and independent of input property order", () => {
    const first = resolveEmbeddingGeneration({
      modelTier: "small",
      vectorDim: 384,
      mlxModel: "custom/mlx",
    });
    const second = resolveEmbeddingGeneration({
      mlxModel: "custom/mlx",
      vectorDim: 384,
      modelTier: "small",
    });

    expect(first.fingerprint).toBe(second.fingerprint);
  });

  it("rejects an unknown tier", () => {
    expect(() => resolveEmbeddingGeneration({ modelTier: "unknown" })).toThrow(
      /unknown model tier/i,
    );
  });

  it("rejects a vector dimension that contradicts the tier", () => {
    expect(() =>
      resolveEmbeddingGeneration({ modelTier: "small", vectorDim: 768 }),
    ).toThrow(/contradicts model tier/i);
  });

  it("rejects an empty effective MLX model", () => {
    expect(() =>
      resolveEmbeddingGeneration({ modelTier: "small", mlxModel: "  " }),
    ).toThrow(/mlx model/i);
  });

  it("rejects surrounding whitespace instead of hashing a different identity", () => {
    expect(() =>
      computeEmbeddingFingerprint({
        tier: "small",
        vectorDim: 384,
        onnxModel: " onnx/a",
        mlxModel: "mlx/a",
        colbertModel: "colbert/a",
      }),
    ).toThrow(/surrounding whitespace/i);
  });

  it("parses only a coherent serialized generation", () => {
    const generation = resolveEmbeddingGeneration({ modelTier: "small" });
    expect(
      parseEmbeddingGeneration(JSON.parse(JSON.stringify(generation))),
    ).toEqual(generation);
    expect(() =>
      parseEmbeddingGeneration({ ...generation, onnxModel: "wrong/model" }),
    ).toThrow(/inconsistent/i);
  });

  it("parses a coherent historical generation without current tier mappings", () => {
    const identity = {
      tier: "retired-tier",
      vectorDim: 512,
      onnxModel: "historical/onnx",
      mlxModel: "historical/mlx",
      colbertModel: "historical/colbert",
    };
    const historical = {
      ...identity,
      fingerprint: computeEmbeddingFingerprint(identity),
    };

    expect(parseEmbeddingGeneration(historical)).toEqual(historical);
  });

  it("compares a complete persisted identity using its historical model IDs", () => {
    const configured = resolveEmbeddingGeneration({ modelTier: "small" });
    const identity = {
      tier: "small",
      vectorDim: configured.vectorDim,
      onnxModel: "historical/onnx",
      mlxModel: "historical/mlx",
      colbertModel: "historical/colbert",
    };
    const fingerprint = computeEmbeddingFingerprint(identity);
    const comparison = compareEmbeddingGeneration(
      {
        modelTier: identity.tier,
        vectorDim: identity.vectorDim,
        embedModel: identity.onnxModel,
        mlxModel: identity.mlxModel,
        colbertModel: identity.colbertModel,
        embeddingFingerprint: fingerprint,
      },
      configured,
    );

    expect(comparison.built).toEqual({ ...identity, fingerprint });
    expect(comparison.state).toBe("stale");
  });

  it("allows ONNX fallback only for the tier's default compatible pair", () => {
    const generation = resolveEmbeddingGeneration({ modelTier: "small" });
    const custom = resolveEmbeddingGeneration({
      modelTier: "small",
      mlxModel: "custom/mlx",
    });

    expect(isOnnxFallbackCompatible(generation)).toBe(true);
    expect(isOnnxFallbackCompatible(custom)).toBe(false);
  });

  it("distinguishes legacy, current, and stale project identities", () => {
    const small = resolveEmbeddingGeneration({ modelTier: "small" });
    const standard = resolveEmbeddingGeneration({ modelTier: "standard" });
    expect(
      compareEmbeddingGeneration({ modelTier: "small", vectorDim: 384 }, small)
        .state,
    ).toBe("legacy");
    expect(
      compareEmbeddingGeneration(
        {
          modelTier: "small",
          vectorDim: 384,
          embeddingFingerprint: small.fingerprint,
        },
        small,
      ).state,
    ).toBe("current");
    expect(
      compareEmbeddingGeneration(
        { modelTier: "small", vectorDim: 384 },
        standard,
      ).state,
    ).toBe("stale");
  });
});

describe("computeEmbeddingFingerprint", () => {
  const base = {
    tier: "small",
    vectorDim: 384,
    onnxModel: "onnx/a",
    mlxModel: "mlx/a",
    colbertModel: "colbert/a",
  };

  it("keeps the v1 canonical digest stable", () => {
    expect(computeEmbeddingFingerprint(base)).toBe(
      "20457a6aee0f1a77c2a8edb9a39066193e48487700afc42ca6fa0640d47cf966",
    );
  });

  it.each([
    ["tier", "standard"],
    ["vectorDim", 768],
    ["onnxModel", "onnx/b"],
    ["mlxModel", "mlx/b"],
    ["colbertModel", "colbert/b"],
  ] as const)("changes when %s changes", (field, value) => {
    expect(computeEmbeddingFingerprint({ ...base, [field]: value })).not.toBe(
      computeEmbeddingFingerprint(base),
    );
  });
});

describe("in-place migration rule", () => {
  const configured = resolveEmbeddingGeneration({ modelTier: "small" });
  const persisted = (
    overrides: Partial<{
      tier: string;
      vectorDim: number;
      onnxModel: string;
      mlxModel: string;
      colbertModel: string;
      onnxProfile: string | undefined;
      chunkerVersion: number | undefined;
    }> = {},
  ) => {
    const identity = {
      tier: overrides.tier ?? configured.tier,
      vectorDim: overrides.vectorDim ?? configured.vectorDim,
      onnxModel: overrides.onnxModel ?? configured.onnxModel,
      mlxModel: overrides.mlxModel ?? configured.mlxModel,
      colbertModel: overrides.colbertModel ?? configured.colbertModel,
      ...("onnxProfile" in overrides
        ? overrides.onnxProfile === undefined
          ? {}
          : { onnxProfile: overrides.onnxProfile }
        : { onnxProfile: configured.onnxProfile }),
    };
    return {
      modelTier: identity.tier,
      vectorDim: identity.vectorDim,
      embedModel: identity.onnxModel,
      mlxModel: identity.mlxModel,
      colbertModel: identity.colbertModel,
      ...(identity.onnxProfile === undefined
        ? {}
        : { onnxProfile: identity.onnxProfile }),
      embeddingFingerprint: computeEmbeddingFingerprint(identity),
      ...("chunkerVersion" in overrides
        ? overrides.chunkerVersion === undefined
          ? {}
          : { chunkerVersion: overrides.chunkerVersion }
        : { chunkerVersion: CONFIG.CHUNKER_VERSION }),
    };
  };

  it("reads the configured identity at the current chunker as current", () => {
    expect(compareEmbeddingGeneration(persisted(), configured).state).toBe(
      "current",
    );
  });

  it("migrates a profile-only change", () => {
    const previousProfile = "dense=model_quantized.onnx;colbert=1-per-call";
    expect(
      compareEmbeddingGeneration(
        persisted({ onnxProfile: previousProfile }),
        configured,
      ).state,
    ).toBe("migrating");
    expect(
      compareEmbeddingGeneration(
        persisted({ onnxProfile: undefined }),
        configured,
      ).state,
    ).toBe("migrating");
  });

  it("migrates a chunker-only change and ignores an unstamped chunker", () => {
    expect(
      compareEmbeddingGeneration(
        persisted({ chunkerVersion: CONFIG.CHUNKER_VERSION - 1 }),
        configured,
      ).state,
    ).toBe("migrating");
    expect(
      compareEmbeddingGeneration(
        persisted({ chunkerVersion: undefined }),
        configured,
      ).state,
    ).toBe("current");
    expect(
      compareEmbeddingGeneration(
        persisted({ chunkerVersion: 6 }),
        configured,
        6,
      ).state,
    ).toBe("current");
  });

  it.each([
    ["tier and dimension", { tier: "standard", vectorDim: 768 }],
    ["ONNX model", { onnxModel: "other/onnx" }],
    ["MLX model", { mlxModel: "other/mlx" }],
    ["ColBERT model", { colbertModel: "other/colbert" }],
  ] as const)("keeps a %s change stale", (_label, change) => {
    const identity = persisted({
      ...change,
      chunkerVersion: CONFIG.CHUNKER_VERSION - 1,
    });
    expect(compareEmbeddingGeneration(identity, configured).state).toBe(
      "stale",
    );
  });

  it("names the rule in one function", () => {
    expect(canMigrateInPlace(configured, configured)).toBe(true);
    expect(
      canMigrateInPlace({ ...configured, onnxProfile: "x" }, configured),
    ).toBe(true);
    expect(
      canMigrateInPlace({ ...configured, vectorDim: 768 }, configured),
    ).toBe(false);
  });

  it("marks a file with the fingerprint and chunker version", () => {
    expect(embeddingGenerationMark(configured, 7)).toBe(
      `${configured.fingerprint}/chunker-7`,
    );
    expect(embeddingGenerationMark(configured)).toBe(
      `${configured.fingerprint}/chunker-${CONFIG.CHUNKER_VERSION}`,
    );
  });

  it("leaves the ONNX profile out of the gemma2 identity", () => {
    const gemma = resolveEmbeddingGeneration({ modelTier: "gemma2" });
    expect(gemma.onnxProfile).toBeUndefined();
    const stampedWithProfile = {
      tier: gemma.tier,
      vectorDim: gemma.vectorDim,
      onnxModel: gemma.onnxModel,
      mlxModel: gemma.mlxModel,
      colbertModel: gemma.colbertModel,
      onnxProfile: "dense=model_quantized.onnx;colbert=1-per-call",
    };
    const comparison = compareEmbeddingGeneration(
      {
        modelTier: gemma.tier,
        vectorDim: gemma.vectorDim,
        embedModel: gemma.onnxModel,
        mlxModel: gemma.mlxModel,
        colbertModel: gemma.colbertModel,
        onnxProfile: stampedWithProfile.onnxProfile,
        embeddingFingerprint: computeEmbeddingFingerprint(stampedWithProfile),
        chunkerVersion: CONFIG.CHUNKER_VERSION,
      },
      gemma,
    );
    expect(comparison.state).toBe("current");
  });
});
