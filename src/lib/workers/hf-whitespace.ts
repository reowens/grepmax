import type { PreTrainedTokenizer } from "@huggingface/transformers";

// Whitespace as the Hugging Face tokenizers library matches `\s` (Oniguruma,
// Unicode White_Space). JavaScript's `\s` also matches U+FEFF and misses
// U+0085, so transformers.js splits a space and U+FEFF into 2 pieces where
// the model's tokenizer keeps 1.
const WS =
  "\\t\\n\\v\\f\\r \\x85\\xa0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000";

const byteLevelPattern = () =>
  new RegExp(
    `'s|'t|'re|'ve|'m|'ll|'d| ?\\p{L}+| ?\\p{N}+| ?[^${WS}\\p{L}\\p{N}]+|[${WS}]+(?![^${WS}])|[${WS}]+`,
    "gu",
  );

type PreTokenizerNode = {
  tokenizers?: PreTokenizerNode[];
  pattern?: RegExp;
  use_regex?: boolean;
  byte_encoder?: unknown;
};

function patch(node: PreTokenizerNode | null | undefined): number {
  if (!node) return 0;
  if (Array.isArray(node.tokenizers)) {
    return node.tokenizers.reduce((n, child) => n + patch(child), 0);
  }
  if (node.byte_encoder && node.pattern instanceof RegExp) {
    node.pattern = byteLevelPattern();
    return 1;
  }
  return 0;
}

/**
 * Gives a loaded tokenizer's ByteLevel pre-tokenizers the split the model's
 * own tokenizer makes. Returns how many it changed.
 */
export function matchHfWhitespace(tokenizer: PreTrainedTokenizer): number {
  const inner = (
    tokenizer as unknown as {
      _tokenizer?: { pre_tokenizer?: PreTokenizerNode };
    }
  )._tokenizer;
  return patch(inner?.pre_tokenizer);
}
