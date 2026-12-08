import { createHash } from "node:crypto";
import { CONFIG, MODEL_IDS, MODEL_TIERS } from "../../config";
import {
  GEMMA2_CONTRACT_DIGEST,
  GEMMA2_MODEL,
} from "../workers/embeddings/gemma2";

/** The dense weights file the ONNX path loads from `<onnxModel>/onnx/`. */
export const ONNX_DENSE_FILE = "model_quantized.onnx";

/**
 * How the ONNX models turn a chunk into vectors: the int8 dense file, a dense
 * input over 256 tokens that still ends in `[SEP]` (`encodeDense`; before
 * `sep256` it ended on a content token), and ColBERT run 1 chunk per call (its
 * int8 activation scale is per input tensor, so batching made a chunk's
 * vectors depend on its neighbours). A stamped identity written before it
 * existed omits it and reads as stale.
 */
export const ONNX_PROFILE = `dense=${ONNX_DENSE_FILE};sep256;colbert=1-per-call`;

export interface EmbeddingGenerationIdentity {
  tier: string;
  vectorDim: number;
  onnxModel: string;
  mlxModel: string;
  colbertModel: string;
  onnxProfile?: string;
}

export interface EmbeddingGenerationConfig extends EmbeddingGenerationIdentity {
  fingerprint: string;
}

export interface EmbeddingGenerationInput {
  modelTier: string;
  vectorDim?: number;
  mlxModel?: string;
}

export interface PersistedEmbeddingIdentity {
  modelTier: string;
  vectorDim: number;
  embedModel?: string;
  mlxModel?: string;
  colbertModel?: string;
  onnxProfile?: string;
  embeddingFingerprint?: string;
  /** CONFIG.CHUNKER_VERSION the store was last stamped at; absent means unknown. */
  chunkerVersion?: number;
}

/**
 * `migrating`: the store differs from the configured generation only in ways
 * that can be fixed file by file (`canMigrateInPlace`), so it stays searchable
 * while each file is re-embedded. `stale` needs `gmax repair --rebuild`.
 */
export type EmbeddingIdentityState =
  | "current"
  | "legacy"
  | "migrating"
  | "stale";

function requireModelId(label: string, value: string): string {
  const normalized = value.trim();
  if (!normalized) throw new Error(`${label} must be a non-empty model ID`);
  if (normalized !== value) {
    throw new Error(`${label} must not contain surrounding whitespace`);
  }
  return value;
}

export function computeEmbeddingFingerprint(
  identity: EmbeddingGenerationIdentity,
): string {
  if (!Number.isInteger(identity.vectorDim) || identity.vectorDim <= 0) {
    throw new Error("Embedding vector dimension must be a positive integer");
  }
  if (identity.mlxModel === GEMMA2_MODEL && identity.tier !== "gemma2")
    throw new Error("The pinned Gemma model requires the gemma2 tier");
  const canonical = [
    "gmax-embedding-generation-v1",
    requireModelId("Model tier", identity.tier),
    identity.vectorDim,
    requireModelId("ONNX model", identity.onnxModel),
    requireModelId("MLX model", identity.mlxModel),
    requireModelId("ColBERT model", identity.colbertModel),
  ];
  if (identity.onnxProfile !== undefined)
    canonical.push(requireModelId("ONNX profile", identity.onnxProfile));
  if (identity.tier === "gemma2") {
    if (
      identity.mlxModel !== GEMMA2_MODEL ||
      identity.onnxModel !== MODEL_TIERS.gemma2.onnxModel ||
      identity.vectorDim !== 768
    )
      throw new Error("Gemma requires its pinned text-only MLX identity");
    canonical.push(GEMMA2_CONTRACT_DIGEST);
  }
  return createHash("sha256").update(JSON.stringify(canonical)).digest("hex");
}

export function resolveEmbeddingGeneration(
  input: EmbeddingGenerationInput,
): Readonly<EmbeddingGenerationConfig> {
  const tier = MODEL_TIERS[input.modelTier];
  if (!tier) throw new Error(`Unknown model tier: ${input.modelTier}`);
  if (input.vectorDim !== undefined && input.vectorDim !== tier.vectorDim) {
    throw new Error(
      `Vector dimension ${input.vectorDim} contradicts model tier ${input.modelTier} (${tier.vectorDim})`,
    );
  }

  const identity: EmbeddingGenerationIdentity = {
    tier: tier.id,
    vectorDim: tier.vectorDim,
    onnxModel: tier.onnxModel,
    mlxModel: requireModelId("MLX model", input.mlxModel ?? tier.mlxModel),
    colbertModel: MODEL_IDS.colbert,
    // Gemma never runs the ONNX dense or ColBERT encoders, so their profile
    // is not part of its identity.
    ...(tier.id === "gemma2" ? {} : { onnxProfile: ONNX_PROFILE }),
  };
  return Object.freeze({
    ...identity,
    fingerprint: computeEmbeddingFingerprint(identity),
  });
}

export function parseEmbeddingGeneration(
  value: unknown,
): Readonly<EmbeddingGenerationConfig> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Invalid embedding generation");
  }
  const candidate = value as Partial<EmbeddingGenerationConfig>;
  if (
    typeof candidate.tier !== "string" ||
    typeof candidate.vectorDim !== "number" ||
    typeof candidate.onnxModel !== "string" ||
    typeof candidate.mlxModel !== "string" ||
    typeof candidate.colbertModel !== "string" ||
    (candidate.onnxProfile !== undefined &&
      typeof candidate.onnxProfile !== "string") ||
    typeof candidate.fingerprint !== "string"
  ) {
    throw new Error("Invalid embedding generation");
  }
  const identity: EmbeddingGenerationIdentity = {
    tier: candidate.tier,
    vectorDim: candidate.vectorDim,
    onnxModel: candidate.onnxModel,
    mlxModel: candidate.mlxModel,
    colbertModel: candidate.colbertModel,
    ...(candidate.onnxProfile === undefined
      ? {}
      : { onnxProfile: candidate.onnxProfile }),
  };
  if (candidate.fingerprint !== computeEmbeddingFingerprint(identity)) {
    throw new Error("Embedding generation identity is inconsistent");
  }
  return Object.freeze({ ...identity, fingerprint: candidate.fingerprint });
}

export function isOnnxFallbackCompatible(
  generation: Readonly<EmbeddingGenerationConfig>,
): boolean {
  const tier = MODEL_TIERS[generation.tier];
  return (
    generation.tier !== "gemma2" &&
    tier?.id === generation.tier &&
    tier.vectorDim === generation.vectorDim &&
    tier.onnxModel === generation.onnxModel &&
    tier.mlxModel === generation.mlxModel &&
    generation.onnxProfile === ONNX_PROFILE
  );
}

/**
 * Whether a store built with `built` can move to `configured` in place: the
 * tier, vector size and every model id are the same, so only the ONNX profile
 * (and, checked separately, the chunker version) differs. Each file is then
 * re-embedded on its own and old and new rows can be searched side by side.
 */
export function canMigrateInPlace(
  built: Readonly<EmbeddingGenerationIdentity>,
  configured: Readonly<EmbeddingGenerationIdentity>,
): boolean {
  return (
    built.tier === configured.tier &&
    built.vectorDim === configured.vectorDim &&
    built.onnxModel === configured.onnxModel &&
    built.mlxModel === configured.mlxModel &&
    built.colbertModel === configured.colbertModel
  );
}

/**
 * The generation a file's rows were embedded with, as recorded in its
 * MetaCache entry: the embedding fingerprint plus the chunker version.
 */
export function embeddingGenerationMark(
  generation: Readonly<Pick<EmbeddingGenerationConfig, "fingerprint">>,
  chunkerVersion: number = CONFIG.CHUNKER_VERSION,
): string {
  return `${generation.fingerprint}/chunker-${chunkerVersion}`;
}

export function compareEmbeddingGeneration(
  persisted: PersistedEmbeddingIdentity,
  configured: Readonly<EmbeddingGenerationConfig>,
  chunkerVersion: number = CONFIG.CHUNKER_VERSION,
): {
  built: Readonly<EmbeddingGenerationConfig>;
  state: EmbeddingIdentityState;
} {
  const hasExactIdentity =
    persisted.embeddingFingerprint !== undefined &&
    persisted.embedModel !== undefined &&
    persisted.mlxModel !== undefined &&
    persisted.colbertModel !== undefined;
  const built = hasExactIdentity
    ? parseEmbeddingGeneration({
        tier: persisted.modelTier,
        vectorDim: persisted.vectorDim,
        onnxModel: persisted.embedModel,
        mlxModel: persisted.mlxModel,
        colbertModel: persisted.colbertModel,
        onnxProfile: persisted.onnxProfile,
        fingerprint: persisted.embeddingFingerprint,
      })
    : resolveEmbeddingGeneration({
        modelTier: persisted.modelTier,
        vectorDim: persisted.vectorDim,
        ...(persisted.mlxModel === undefined
          ? {}
          : { mlxModel: persisted.mlxModel }),
      });
  const chunkerBehind =
    persisted.chunkerVersion !== undefined &&
    persisted.chunkerVersion < chunkerVersion;
  const fingerprintDiffers =
    (persisted.embeddingFingerprint ?? built.fingerprint) !==
    configured.fingerprint;
  // A Gemma store stamped while its fingerprint still carried the ONNX
  // profile holds the same vectors: Gemma never runs that path.
  const gemmaProfileOnly =
    built.tier === "gemma2" && canMigrateInPlace(built, configured);
  let state: EmbeddingIdentityState;
  if (fingerprintDiffers && !gemmaProfileOnly) {
    state = canMigrateInPlace(built, configured) ? "migrating" : "stale";
  } else if (chunkerBehind) {
    state = "migrating";
  } else {
    state = persisted.embeddingFingerprint ? "current" : "legacy";
  }
  return { built, state };
}
