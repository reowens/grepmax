// gmax's embedding columns for each text, on the ONNX CPU path the worker
// takes (GraniteModel.runBatch, then ColbertModel.runBatch with those dense
// vectors), as JSON lines in the shape `gmaxd embed` prints.
// usage: tsx embed-rows.ts <models dir> <texts.json> <out.jsonl>
import { readFileSync, writeFileSync } from "node:fs";
import { CONFIG, MODEL_IDS } from "../../../src/config";
import { ColbertModel } from "../../../src/lib/workers/embeddings/colbert";
import { GraniteModel } from "../../../src/lib/workers/embeddings/granite";

async function main() {
  const [models, textsFile, out] = process.argv.slice(2);
  const texts: string[] = JSON.parse(readFileSync(textsFile, "utf8"));
  const granite = new GraniteModel(CONFIG.VECTOR_DIM, MODEL_IDS.embed, models);
  const colbert = new ColbertModel(MODEL_IDS.colbert, models);
  await colbert.load();
  const lines: string[] = [];
  for (const text of texts) {
    const dense = await granite.runBatch([text]);
    const [h] = await colbert.runBatch([text], dense, CONFIG.VECTOR_DIM);
    lines.push(
      JSON.stringify({
        vector: Array.from(h.dense),
        colbert: Array.from(h.colbert),
        colbert_scale: h.scale,
        pooled_colbert_48d: Array.from(h.pooled_colbert_48d ?? []),
        doc_token_ids: h.token_ids ?? [],
      }),
    );
  }
  writeFileSync(out, `${lines.join("\n")}\n`);
  await Promise.all([granite.dispose(), colbert.dispose()]);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
