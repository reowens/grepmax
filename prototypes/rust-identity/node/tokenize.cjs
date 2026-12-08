#!/usr/bin/env node
// gmax's own tokenization of embedding inputs, with no model session.
//
// ColBERT ids come from the worker's ColBERTTokenizer.encodeDoc. Dense ids
// come from the same AutoTokenizer call GraniteModel.inferBatch makes (one
// text per call, padding, truncation, max_length 256); GraniteModel itself is
// not constructed because its load() creates an ONNX session.
//
// usage: node tokenize.cjs <gmax-install-root> <in.jsonl> <out.jsonl>
//   in:  {"key": string, "text": string} per line
//   out: {"key", "colbert": {ids, mask}, "dense": {ids, mask, type_ids}} per line

const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

async function main() {
  const [gmaxRoot, inPath, outPath] = process.argv.slice(2);
  if (!gmaxRoot || !inPath || !outPath) {
    console.error("usage: tokenize.cjs <gmax-install-root> <in.jsonl> <out.jsonl>");
    process.exit(2);
  }
  const transformers = require(
    require.resolve("@huggingface/transformers", {
      paths: [path.join(gmaxRoot, "dist", "lib", "workers")],
    }),
  );
  const { ColBERTTokenizer } = require(
    path.join(gmaxRoot, "dist", "lib", "workers", "colbert-tokenizer.js"),
  );

  const models = path.join(os.homedir(), ".gmax", "models");
  // The worker sets these at import (orchestrator.ts); remote fetches stay off
  // here so only the local tokenizer files can be read.
  transformers.env.cacheDir = models;
  transformers.env.allowLocalModels = true;
  transformers.env.allowRemoteModels = false;

  const colbert = new ColBERTTokenizer();
  await colbert.init(
    path.join(models, "ryandono", "mxbai-edge-colbert-v0-17m-onnx-int8"),
  );
  const dense = await transformers.AutoTokenizer.from_pretrained(
    path.join(
      models,
      "onnx-community",
      "granite-embedding-small-english-r2-ONNX",
    ),
  );

  // GraniteModel.load gives the dense tokenizer the model's whitespace split
  // (hf-whitespace.ts); installs from before that have no such file.
  const hfWhitespace = path.join(
    gmaxRoot,
    "dist",
    "lib",
    "workers",
    "hf-whitespace.js",
  );
  if (fs.existsSync(hfWhitespace)) {
    require(hfWhitespace).matchHfWhitespace(dense);
  }

  const out = fs.openSync(outPath, "w");
  fs.writeSync(
    out,
    `${JSON.stringify({ key: "__special__", colbert: colbert.specialTokenIds, transformers: transformers.env.version })}\n`,
  );
  const lines = fs.readFileSync(inPath, "utf8").split("\n").filter(Boolean);
  for (const line of lines) {
    const { key, text } = JSON.parse(line);
    const doc = await colbert.encodeDoc(text);
    const enc = await dense([text], {
      padding: true,
      truncation: true,
      max_length: 256,
    });
    const arr = (t) => (t ? Array.from(t.data, (v) => Number(v)) : null);
    fs.writeSync(
      out,
      `${JSON.stringify({
        key,
        colbert: {
          ids: doc.input_ids.map(Number),
          mask: doc.attention_mask.map(Number),
        },
        dense: {
          ids: arr(enc.input_ids),
          mask: arr(enc.attention_mask),
          type_ids: arr(enc.token_type_ids),
        },
      })}\n`,
    );
  }
  fs.closeSync(out);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
