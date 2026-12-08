import { PreTrainedTokenizer } from "@huggingface/transformers";
import { describe, expect, it } from "vitest";
import {
  DENSE_MAX_TOKENS,
  encodeDense,
} from "../src/lib/workers/embeddings/granite";

const CLS = 1;
const SEP = 2;
const PAD = 0;

// A word-level tokenizer with the dense model's template: [CLS] text [SEP].
function fixtureTokenizer(): PreTrainedTokenizer {
  const vocab: Record<string, number> = {
    "[PAD]": PAD,
    "[CLS]": CLS,
    "[SEP]": SEP,
  };
  for (let i = 0; i < 600; i++) vocab[`w${i}`] = 3 + i;
  const special = (content: string) => ({
    id: vocab[content],
    content,
    single_word: false,
    lstrip: false,
    rstrip: false,
    normalized: false,
    special: true,
  });
  return new PreTrainedTokenizer(
    {
      version: "1.0",
      added_tokens: ["[PAD]", "[CLS]", "[SEP]"].map(special),
      normalizer: null,
      pre_tokenizer: { type: "WhitespaceSplit" },
      model: { type: "WordLevel", vocab, unk_token: "[PAD]" },
      post_processor: {
        type: "TemplateProcessing",
        single: [
          { SpecialToken: { id: "[CLS]", type_id: 0 } },
          { Sequence: { id: "A", type_id: 0 } },
          { SpecialToken: { id: "[SEP]", type_id: 0 } },
        ],
        pair: [],
        special_tokens: {
          "[CLS]": { id: "[CLS]", ids: [CLS], tokens: ["[CLS]"] },
          "[SEP]": { id: "[SEP]", ids: [SEP], tokens: ["[SEP]"] },
        },
      },
      decoder: null,
    },
    { cls_token: "[CLS]", sep_token: "[SEP]", pad_token: "[PAD]" },
  );
}

const words = (n: number) =>
  Array.from({ length: n }, (_, i) => `w${i}`).join(" ");
const row = (ids: BigInt64Array, r: number, seq: number) =>
  Array.from(ids.slice(r * seq, (r + 1) * seq), Number);

describe("encodeDense", () => {
  it("ends a long input in [SEP] at exactly 256 ids", async () => {
    const { inputIds, seqLen } = await encodeDense(fixtureTokenizer(), [
      words(500),
    ]);
    const ids = Array.from(inputIds, Number);
    expect(seqLen).toBe(DENSE_MAX_TOKENS);
    expect(ids).toHaveLength(256);
    expect(ids[0]).toBe(CLS);
    expect(ids[255]).toBe(SEP);
    // [CLS], then the first 254 content tokens, as the HF tokenizer keeps.
    expect(ids.slice(1, 255)).toEqual(
      Array.from({ length: 254 }, (_, i) => 3 + i),
    );
  });

  it("leaves an input that fits unchanged", async () => {
    for (const n of [5, 254]) {
      const { inputIds } = await encodeDense(fixtureTokenizer(), [words(n)]);
      expect(Array.from(inputIds, Number)).toEqual([
        CLS,
        ...Array.from({ length: n }, (_, i) => 3 + i),
        SEP,
      ]);
    }
  });

  it("ends only the full rows of a padded batch in [SEP]", async () => {
    const { inputIds, attentionMask, seqLen } = await encodeDense(
      fixtureTokenizer(),
      [words(3), words(300)],
    );
    expect(seqLen).toBe(256);
    const short = row(inputIds, 0, seqLen);
    expect(short.slice(0, 5)).toEqual([CLS, 3, 4, 5, SEP]);
    expect(short.slice(5).every((id) => id === PAD)).toBe(true);
    expect(Number(attentionMask[seqLen - 1])).toBe(0);
    const long = row(inputIds, 1, seqLen);
    expect(long[0]).toBe(CLS);
    expect(long[255]).toBe(SEP);
    expect(long[254]).toBe(3 + 253);
  });
});
