import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it } from "vitest";
import { TreeSitterChunker } from "../src/lib/index/chunker";
import { chunkSource } from "../src/lib/index/prepared-chunks";

const hasSwiftGrammar = fs.existsSync(
  path.join(os.homedir(), ".gmax", "grammars", "tree-sitter-swift.wasm"),
);

const FIXTURE = path.join(__dirname, "fixtures", "swift-directives.swift");

const OTHER_SWIFT = `enum Mode {
    case fast
    case slow
}

func pick(_ fast: Bool) -> Mode {
    fast ? .fast : .slow
}
`;

// The tree-sitter-swift 0.7.1 scanner allocates its state with calloc(0, 4).
// tree-sitter creates the scanner at the start of every parse, so once the
// WASM heap has been reused a parse reads leftover bytes as a raw-string hash
// count and misparses `#if` and raw strings. The bundled 0.7.4 grammar has
// upstream's fix and readGrammarWasm patches an older cached 0.7.1; either
// way every parse must give these spans, the clean parse.
const EXPECTED_SPANS = [
  "0-2:block",
  "2-13:class",
  "6-12:function",
  "15-30:class",
  "18-21:function",
  "23-29:function",
  "32-39:function",
  "41-43:function",
];

async function parseFixture(chunker: TreeSitterChunker, content: string) {
  const parsed = await chunker.parseForChunking(FIXTURE, content);
  if (!parsed) throw new Error("Swift fixture did not parse");
  const sexp = parsed.tree.rootNode.toString();
  const chunks = await chunkSource(chunker, FIXTURE, content, parsed);
  const spans = chunks
    .filter((c) => !c.isAnchor)
    .map((c) => `${c.startLine}-${c.endLine}:${c.type}`);
  return { sexp, spans };
}

describe.skipIf(!hasSwiftGrammar)("Swift parse in a long-lived process", () => {
  it("gives the same clean tree and chunks on every parse", async () => {
    const content = fs.readFileSync(FIXTURE, "utf8");
    const chunker = new TreeSitterChunker();
    await chunker.init();

    const first = await parseFixture(chunker, content);
    await chunkSource(chunker, "other.swift", OTHER_SWIFT);
    const second = await parseFixture(chunker, content);
    const third = await parseFixture(chunker, content);

    for (const run of [first, second, third]) {
      expect(run.sexp).not.toMatch(/\((ERROR|MISSING)/);
      expect(run.sexp.match(/\(function_declaration/g)).toHaveLength(5);
      expect(run.spans).toEqual(EXPECTED_SPANS);
    }
    expect(second.sexp).toBe(first.sexp);
    expect(third.sexp).toBe(first.sexp);
  });
});
