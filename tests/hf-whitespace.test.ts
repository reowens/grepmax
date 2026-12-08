import { PreTrainedTokenizer } from "@huggingface/transformers";
import { describe, expect, it } from "vitest";
import { matchHfWhitespace } from "../src/lib/workers/hf-whitespace";

// GPT-2's byte-to-character map, which ByteLevel tokenizers use.
function byteChars(): string[] {
  const bs: number[] = [];
  for (let b = 0x21; b <= 0x7e; b++) bs.push(b);
  for (let b = 0xa1; b <= 0xac; b++) bs.push(b);
  for (let b = 0xae; b <= 0xff; b++) bs.push(b);
  const cs = [...bs];
  let n = 0;
  for (let b = 0; b < 256; b++) {
    if (!bs.includes(b)) {
      bs.push(b);
      cs.push(256 + n++);
    }
  }
  const out: string[] = new Array(256);
  bs.forEach((b, i) => {
    out[b] = String.fromCharCode(cs[i]);
  });
  return out;
}

// A ByteLevel BPE tokenizer with the pre-tokenizer settings of gmax's 2
// models and merges for U+FEFF (ï»¿ in byte characters) after a space or
// before "#", and for U+0085 (Âħ) after a space.
function fixtureTokenizer(): PreTrainedTokenizer {
  const vocab: Record<string, number> = {};
  for (const c of byteChars()) vocab[c] = Object.keys(vocab).length;
  for (const t of ["ï»", "ï»¿", "Ġï»¿", "ï»¿#", "Âħ", "ĠÂħ"]) {
    vocab[t] = Object.keys(vocab).length;
  }
  const byteLevel = {
    type: "ByteLevel",
    add_prefix_space: false,
    trim_offsets: true,
    use_regex: true,
  };
  const json = {
    version: "1.0",
    truncation: null,
    padding: null,
    added_tokens: [],
    normalizer: { type: "NFC" },
    pre_tokenizer: byteLevel,
    post_processor: null,
    decoder: byteLevel,
    model: {
      type: "BPE",
      dropout: null,
      unk_token: null,
      continuing_subword_prefix: null,
      end_of_word_suffix: null,
      fuse_unk: false,
      byte_fallback: false,
      ignore_merges: false,
      vocab,
      merges: ["ï »", "ï» ¿", "Ġ ï»¿", "ï»¿ #", "Â ħ", "Ġ Âħ"],
    },
  };
  return new PreTrainedTokenizer(json, {});
}

// Expected tokens are what the Hugging Face tokenizers library gives for
// the same tokenizer and text.
const cases: Array<[string, string[], string[]]> = [
  ["a \uFEFFb", ["a", "Ġï»¿", "b"], ["a", "Ġ", "ï»¿", "b"]],
  ["\uFEFF# a", ["ï»¿#", "Ġ", "a"], ["ï»¿", "#", "Ġ", "a"]],
  ["a \u0085b", ["a", "Ġ", "Âħ", "b"], ["a", "ĠÂħ", "b"]],
];

describe("matchHfWhitespace", () => {
  it("splits U+FEFF and U+0085 the way the model's tokenizer does", () => {
    const tokenizer = fixtureTokenizer();
    expect(matchHfWhitespace(tokenizer)).toBe(1);
    for (const [text, hf] of cases) {
      expect(tokenizer.tokenize(text)).toEqual(hf);
    }
  });

  it("transformers.js alone splits them differently", () => {
    const tokenizer = fixtureTokenizer();
    for (const [text, , js] of cases) {
      expect(tokenizer.tokenize(text)).toEqual(js);
    }
  });
});
