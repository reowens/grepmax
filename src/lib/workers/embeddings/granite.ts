import * as fs from "node:fs";
import * as path from "node:path";
import {
  AutoTokenizer,
  type PreTrainedTokenizer,
} from "@huggingface/transformers";
import * as ort from "onnxruntime-node";
import { CONFIG, MODEL_IDS, PATHS } from "../../../config";
import { ONNX_DENSE_FILE } from "../../index/embedding-generation";
import { matchHfWhitespace } from "../hf-whitespace";
import { cpuSessionOptions } from "./onnx-options";

const LOG_MODELS =
  process.env.GMAX_DEBUG_MODELS === "1" ||
  process.env.GMAX_DEBUG_MODELS === "true";
const log = (...args: unknown[]) => {
  if (LOG_MODELS) console.log(...args);
};

export const DENSE_MAX_TOKENS = 256;

type EncodedTensor = { data: BigInt64Array; dims?: number[] };

/**
 * The dense model's input ids. transformers.js cuts a long text after adding
 * `[CLS]` and `[SEP]`, so it would end on a content token; the HF tokenizer
 * the MLX path calls keeps `[SEP]`. A row that fills the limit ends with
 * `[SEP]` here too: `[CLS]`, 254 content tokens, `[SEP]` on every backend.
 */
export async function encodeDense(
  tokenizer: PreTrainedTokenizer,
  texts: string[],
) {
  const encoded = await tokenizer(texts, {
    padding: true,
    truncation: true,
    max_length: DENSE_MAX_TOKENS,
  });
  const inputTensor = encoded.input_ids as unknown as EncodedTensor;
  const inputIds = inputTensor.data;
  const attentionMask = (encoded.attention_mask as unknown as EncodedTensor)
    .data;
  const seqLen =
    inputTensor.dims?.[1] ??
    Math.max(1, Math.floor(inputIds.length / texts.length));
  if (seqLen === DENSE_MAX_TOKENS) {
    const sep = BigInt(tokenizer.sep_token_id);
    for (let row = 0; row < texts.length; row++) {
      const last = (row + 1) * seqLen - 1;
      if (attentionMask[last] > 0) inputIds[last] = sep;
    }
  }
  return { encoded, inputIds, attentionMask, seqLen };
}

export class GraniteModel {
  private session: ort.InferenceSession | null = null;
  private tokenizer: PreTrainedTokenizer | null = null;
  private readonly vectorDimensions: number;

  constructor(
    vectorDim?: number,
    private readonly modelId = process.env.GMAX_EMBED_ONNX_MODEL ||
      MODEL_IDS.embed,
    private readonly cacheRoot = PATHS.models,
    private readonly modelFile = ONNX_DENSE_FILE,
  ) {
    this.vectorDimensions = vectorDim ?? CONFIG.VECTOR_DIM;
  }

  private resolvePaths(): { modelPath: string; tokenizerPath: string } {
    // Exactly the file the embedding generation names: another weights file
    // would write vectors the stored identity does not describe.
    const basePath = path.join(this.cacheRoot, this.modelId);
    const modelPath = path.join(basePath, "onnx", this.modelFile);
    if (fs.existsSync(modelPath)) {
      return { modelPath, tokenizerPath: basePath };
    }
    throw new Error(
      `Granite ONNX model not found: ${modelPath}. Run gmax setup to download it.`,
    );
  }

  async load() {
    if (this.session && this.tokenizer) return;

    const { modelPath, tokenizerPath } = this.resolvePaths();
    log(`Worker: Loading Granite ONNX session from ${modelPath}`);

    this.tokenizer = await AutoTokenizer.from_pretrained(tokenizerPath);
    matchHfWhitespace(this.tokenizer);

    this.session = await ort.InferenceSession.create(
      modelPath,
      cpuSessionOptions(),
    );
  }

  async dispose(): Promise<void> {
    const session = this.session;
    this.session = null;
    this.tokenizer = null;
    if (session) await session.release();
  }

  isReady(): boolean {
    return !!(this.session && this.tokenizer);
  }

  private meanPool(
    hidden: Float32Array,
    attention: BigInt64Array,
    batch: number,
    seq: number,
    hiddenDim: number,
    targetDim: number,
  ): Float32Array[] {
    const vectors: Float32Array[] = [];
    const seqFromMask = attention.length / Math.max(1, batch);
    const usableSeq = Math.min(seq, seqFromMask);
    const dim = Math.min(hiddenDim, targetDim);

    for (let b = 0; b < batch; b++) {
      const sum = new Float32Array(dim);
      let count = 0;
      const attOffset = b * seqFromMask;
      const hiddenOffset = b * seq * hiddenDim;

      for (let s = 0; s < usableSeq; s++) {
        if (attention[attOffset + s] > 0) {
          count++;
          const tokenOffset = hiddenOffset + s * hiddenDim;
          for (let d = 0; d < dim; d++) {
            sum[d] += hidden[tokenOffset + d];
          }
        }
      }

      if (count === 0) count = 1;
      let norm = 0;
      for (let d = 0; d < dim; d++) {
        sum[d] /= count;
        norm += sum[d] * sum[d];
      }
      norm = Math.sqrt(norm) || 1;
      for (let d = 0; d < dim; d++) {
        sum[d] /= norm;
      }

      if (dim < targetDim) {
        const padded = new Float32Array(targetDim);
        padded.set(sum);
        vectors.push(padded);
      } else {
        vectors.push(sum);
      }
    }

    return vectors;
  }

  async runBatch(
    texts: string[],
    existingOnly = false,
  ): Promise<Float32Array[]> {
    // Lazy-load: in the normal path MLX/GPU handles dense embedding and this
    // ONNX model is never used, so we avoid paying its resident cost in every
    // worker. load() is idempotent and only runs on the first fallback batch.
    if (existingOnly) {
      if (!this.isReady()) throw new Error("embedding_unavailable");
    } else await this.load();
    if (!this.session || !this.tokenizer) return [];

    // 1 chunk per call: the activations of a padded batch of 16 outgrow the
    // core's cache and cost 20-25% more per chunk, with identical vectors.
    const vectors: Float32Array[] = [];
    for (const text of texts) vectors.push(...(await this.inferBatch([text])));
    return vectors;
  }

  private async inferBatch(texts: string[]): Promise<Float32Array[]> {
    if (!this.session || !this.tokenizer) return [];
    const { encoded, inputIds, attentionMask, seqLen } = await encodeDense(
      this.tokenizer,
      texts,
    );

    const tokenTypeIdsRaw = (
      encoded as Partial<{ token_type_ids: EncodedTensor }>
    ).token_type_ids;
    const tokenTypeIds =
      tokenTypeIdsRaw &&
      tokenTypeIdsRaw.data.length === inputIds.length &&
      tokenTypeIdsRaw.data.length === attentionMask.length
        ? tokenTypeIdsRaw.data
        : new BigInt64Array(inputIds.length).fill(BigInt(0));

    const feeds = {
      input_ids: new ort.Tensor("int64", inputIds, [texts.length, seqLen]),
      attention_mask: new ort.Tensor("int64", attentionMask, [
        texts.length,
        seqLen,
      ]),
      token_type_ids: new ort.Tensor("int64", tokenTypeIds, [
        texts.length,
        seqLen,
      ]),
    };

    const sessionOut = await this.session.run(feeds);
    const hidden =
      sessionOut.last_hidden_state ?? sessionOut[this.session.outputNames[0]];

    if (!hidden) {
      throw new Error("Granite ONNX output missing last_hidden_state");
    }

    const hiddenData = hidden.data as Float32Array;
    const [batch, seq, dim] = hidden.dims as number[];
    return this.meanPool(
      hiddenData,
      attentionMask,
      batch,
      seq,
      dim,
      this.vectorDimensions,
    );
  }
}
