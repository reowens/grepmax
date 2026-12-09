// gmax's own rows for each listed file, before embedding, as JSON lines in the
// shape `gmaxd chunk` prints: processFile's skips (empty, binary,
// machine-generated), chunkSourceWithSkeleton, prepareChunks and the defaults
// insertBatch fills, without `id` and the embedding columns.
// usage: tsx chunk-rows.ts <list of absolute paths> <out.jsonl>
// Grammars load from $HOME/.gmax/grammars: run it with a scratch HOME.
import { readFileSync, writeFileSync } from "node:fs";
import { TreeSitterChunker } from "../../../src/lib/index/chunker";
import {
  chunkSourceWithSkeleton,
  prepareChunks,
} from "../../../src/lib/index/prepared-chunks";
import { Skeletonizer } from "../../../src/lib/skeleton";
import {
  computeContentHash,
  hasNullByte,
  isGeneratedContent,
} from "../../../src/lib/utils/file-utils";

async function main() {
  const [list, out] = process.argv.slice(2);
  const chunker = new TreeSitterChunker();
  const skeletonizer = new Skeletonizer();
  await Promise.all([chunker.init(), skeletonizer.init()]);
  const lines: string[] = [];
  for (const path of readFileSync(list, "utf8").split("\n")) {
    if (!path.trim()) continue;
    const buffer = readFileSync(path);
    const hash = computeContentHash(buffer, path);
    if (buffer.length === 0 || hasNullByte(buffer)) {
      lines.push(JSON.stringify({ path, hash, skipped: "empty or binary" }));
      continue;
    }
    if (isGeneratedContent(buffer, path)) {
      lines.push(
        JSON.stringify({ path, hash, skipped: "machine-generated header" }),
      );
      continue;
    }
    const content = buffer.toString("utf-8");
    const { chunks, skeletonResult } = await chunkSourceWithSkeleton(
      chunker,
      skeletonizer,
      path,
      content,
    );
    const rows = prepareChunks(
      path,
      hash,
      chunks,
      skeletonResult.success ? skeletonResult.skeleton : undefined,
    ).map((r) => ({
      path: r.path,
      hash: r.hash,
      content: r.content,
      display_text: "",
      context_prev: "",
      context_next: "",
      start_line: r.start_line,
      end_line: r.end_line,
      chunk_index: r.chunk_index ?? null,
      is_anchor: r.is_anchor ?? false,
      chunk_type: r.chunk_type ?? "",
      complexity: typeof r.complexity === "number" ? r.complexity : null,
      is_exported: r.is_exported ?? false,
      defined_symbols: r.defined_symbols ?? [],
      referenced_symbols: r.referenced_symbols ?? [],
      type_referenced_symbols: r.type_referenced_symbols ?? [],
      member_referenced_symbols: r.member_referenced_symbols ?? [],
      imports: r.imports ?? [],
      exports: r.exports ?? [],
      role: r.role ?? "",
      parent_symbol: r.parent_symbol ?? "",
      file_skeleton: r.file_skeleton ?? "",
      summary: r.summary ?? null,
      doc_status: r.doc_status ?? null,
    }));
    lines.push(JSON.stringify({ path, hash, rows }));
  }
  writeFileSync(out, lines.length ? `${lines.join("\n")}\n` : "");
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
