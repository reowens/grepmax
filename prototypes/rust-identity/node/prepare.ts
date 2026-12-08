// gmax's own chunking, run fresh in one process from this repo's source: the
// rows each listed file becomes before embedding (chunkSourceWithSkeleton,
// prepareChunks and the defaults insertBatch fills), as JSON lines.
// usage: tsx prepare.ts <list of absolute paths> <out.jsonl>
import { readFileSync, writeFileSync } from "node:fs";
import { chunkSourceWithSkeleton, prepareChunks } from "../../../src/lib/index/prepared-chunks";
import { TreeSitterChunker } from "../../../src/lib/index/chunker";
import { Skeletonizer } from "../../../src/lib/skeleton";
import { computeContentHash, isGeneratedContent } from "../../../src/lib/utils/file-utils";

async function main() {
  const [list, out] = process.argv.slice(2);
  const chunker = new TreeSitterChunker();
  const skeletonizer = new Skeletonizer();
  await Promise.all([chunker.init(), skeletonizer.init()]);
  const lines: string[] = [];
  for (const path of readFileSync(list, "utf8").split("\n").map((l) => l.trim())) {
    if (!path || path.startsWith("#")) continue;
    const buffer = readFileSync(path);
    if (isGeneratedContent(buffer, path)) {
      lines.push(JSON.stringify({ path, skipped: "machine-generated header" }));
      continue;
    }
    const content = buffer.toString("utf-8");
    const { chunks, skeletonResult } = await chunkSourceWithSkeleton(chunker, skeletonizer, path, content);
    const rows = prepareChunks(
      path,
      computeContentHash(buffer, path),
      chunks,
      skeletonResult.success ? skeletonResult.skeleton : undefined,
    ).map((r) => ({
      content: r.content,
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
      doc_status: r.doc_status ?? null,
    }));
    lines.push(JSON.stringify({ path, rows }));
  }
  writeFileSync(out, lines.length ? `${lines.join("\n")}\n` : "");
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
