import { describe, expect, it } from "vitest";
import { ColBERTTokenizer } from "../src/lib/workers/colbert-tokenizer";

const ids = { cls: 1, sep: 2, pad: 3, mask: 4, queryMarker: 5, docMarker: 6 };

function withFakeTokenizer(): ColBERTTokenizer {
  const t = new ColBERTTokenizer();
  // A tokenizer that returns 1 id per word and honors max_length the way
  // transformers.js truncation does.
  const fake = async (
    text: string,
    opts: { max_length: number; truncation: boolean },
  ) => {
    const words = text.split(/\s+/).filter(Boolean);
    const kept = words.slice(0, opts.max_length).map((_, i) => BigInt(100 + i));
    return { input_ids: { data: BigInt64Array.from(kept) } };
  };
  Object.assign(t as object, { tokenizer: fake, specialTokenIds: ids });
  return t;
}

describe("ColBERT query encoding", () => {
  it("keeps [SEP] when a query fills the 32-token window", async () => {
    const t = withFakeTokenizer();
    const long = Array.from({ length: 50 }, (_, i) => `w${i}`).join(" ");
    const { input_ids } = await t.encodeQuery(long);
    const out = input_ids.map(Number);
    expect(out).toHaveLength(32);
    expect(out[0]).toBe(ids.cls);
    expect(out[1]).toBe(ids.queryMarker);
    expect(out[31]).toBe(ids.sep);
  });

  it("pads a short query with [MASK] after [SEP]", async () => {
    const t = withFakeTokenizer();
    const { input_ids } = await t.encodeQuery("find the parser");
    const out = input_ids.map(Number);
    expect(out).toHaveLength(32);
    expect(out.slice(0, 6)).toEqual([ids.cls, ids.queryMarker, 100, 101, 102, ids.sep]);
    expect(out.slice(6).every((id) => id === ids.mask)).toBe(true);
  });
});
