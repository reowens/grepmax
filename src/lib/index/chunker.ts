import * as fs from "node:fs";
import * as path from "node:path";
import { CONFIG } from "../../config";
import { getLanguageByExtension } from "../core/languages";
import type { DocStatus } from "../store/types";
import { GRAMMARS_DIR, readGrammarWasm } from "./grammar-loader";

// web-tree-sitter ships a CommonJS build
const TreeSitter = require("web-tree-sitter");
const Parser = TreeSitter.Parser;
const Language = TreeSitter.Language;

function resolveTreeSitterWasmLocator(): string {
  try {
    return require.resolve("web-tree-sitter/tree-sitter.wasm");
  } catch {
    try {
      const pkgDir = path.dirname(
        require.resolve("web-tree-sitter/package.json"),
      );
      const candidate = path.join(pkgDir, "tree-sitter.wasm");
      if (fs.existsSync(candidate)) return candidate;
    } catch {
      // fall through to final fallback
    }

    return path.join(
      __dirname,
      "..",
      "..",
      "..",
      "node_modules",
      "web-tree-sitter",
      "tree-sitter.wasm",
    );
  }
}

export interface Chunk {
  content: string;
  startLine: number;
  endLine: number;
  type:
    | "function"
    | "method"
    | "class"
    | "interface"
    | "type_alias"
    | "block"
    | "other";
  context?: string[];
  docstring?: string;
  complexity?: number;
  isExported?: boolean;
  definedSymbols?: string[];
  referencedSymbols?: string[];
  /** Capitalized symbols referenced in type position (`: T`, `<T>`, `as T`),
   * kept separate from referencedSymbols so they never inflate the call-edge
   * count used for role/search ranking. */
  typeReferencedSymbols?: string[];
  /** Names called via member/attribute syntax (`obj.method()`), recorded
   * ADDITIVELY: these names are ALSO present in referencedSymbols, so call-graph
   * recall and the role/ranking ref-count are unchanged. This column is dormant
   * substrate for a future receiver-aware resolver that can tell `db.query()`
   * (resolve to the indexed method) from `someMap.get()` (a phantom) — only then
   * can member calls be split out of referencedSymbols without gutting recall. */
  memberReferencedSymbols?: string[];
  role?: string;
  parentSymbol?: string;
}

export type ChunkWithContext = Chunk & {
  context: string[];
  chunkIndex?: number;
  isAnchor?: boolean;
  imports?: string[];
  docStatus?: DocStatus | null;
};

export interface FileMetadata {
  imports: string[];
  exports: string[];
  comments: string[];
}

export interface ChunkingResult {
  chunks: Chunk[];
  metadata: FileMetadata;
}

// Char-stride chunk splitting can slice through a UTF-16 surrogate pair
// (e.g. PDF-extracted math italics like 𝑃), leaving a lone surrogate. That
// poisons the whole embed batch — the HF fast tokenizer rejects non-well-
// formed input — and puts invalid UTF-8 into the vector table's content
// column. Repair to U+FFFD at the chunk emit boundary. (Regex stand-in for
// String.prototype.toWellFormed, which the ES6 lib target doesn't declare.)
const LONE_SURROGATE_TEST =
  /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
const LONE_SURROGATE_ALL = new RegExp(LONE_SURROGATE_TEST.source, "g");

export function repairLoneSurrogates(s: string): string {
  if (!LONE_SURROGATE_TEST.test(s)) return s;
  return s.replace(LONE_SURROGATE_ALL, "�");
}

function isDocLikeFile(filePath: string): boolean {
  const ext = path.extname(filePath).toLowerCase();
  return [".md", ".mdx", ".txt", ".rst", ".adoc"].includes(ext);
}

// Minimal TreeSitter node interface
interface TreeSitterNode {
  type: string;
  text: string;
  startPosition: { row: number; column: number };
  endPosition: { row: number; column: number };
  startIndex: number;
  endIndex: number;
  namedChildren?: TreeSitterNode[];
  parent?: TreeSitterNode;
  childForFieldName?: (field: string) => TreeSitterNode | null;
  previousSibling?: TreeSitterNode | null;
}

interface TreeSitterTree {
  rootNode: TreeSitterNode;
  delete(): void;
}

/** The caller that obtains a parse owns its tree until both traversals finish. */
export interface ChunkParse {
  tree: TreeSitterTree;
  grammarName: string;
  definitionTypes: string[];
}

// TreeSitter Parser and Language types
interface TreeSitterParser {
  init(options: { locator: string }): Promise<void>;
  setLanguage(language: TreeSitterLanguage): void;
  parse(content: string): TreeSitterTree | null;
}

type TreeSitterLanguage = Record<string, never>;

export function formatChunkText(
  chunk: ChunkWithContext,
  filePath: string,
): { content: string; displayText: string } {
  const breadcrumb = [...chunk.context];
  const fileLabel = `File: ${filePath || "unknown"}`;
  const hasFileLabel = breadcrumb.some(
    (entry) => typeof entry === "string" && entry.startsWith("File: "),
  );
  if (!hasFileLabel) {
    breadcrumb.unshift(fileLabel);
  }

  const sections: string[] = [];

  // 1. File path (always first)
  sections.push(`// ${filePath}`);

  // 2. Imports (if available)
  if (chunk.imports && chunk.imports.length > 0) {
    sections.push(
      chunk.imports
        .map((imp) => (imp.startsWith("import") ? imp : `import ${imp}`))
        .join("\n"),
    );
  }

  // 3. Breadcrumb
  const header = breadcrumb.length > 0 ? breadcrumb.join(" > ") : fileLabel;
  sections.push(header);

  // 4. Code content
  sections.push(chunk.content);

  // 5. Docstring (if available)
  if (chunk.docstring) {
    sections.push(chunk.docstring);
  }

  const displayText = sections.join("\n");

  // Embed the rich, contextual text so rerank can see breadcrumbs/imports/etc.
  const content = displayText;

  return { content, displayText };
}

export function buildAnchorChunk(
  filePath: string,
  content: string,
  metadata: FileMetadata,
): Chunk & { context: string[]; chunkIndex: number; isAnchor: boolean } {
  const lines = content.split("\n");

  const preamble: string[] = [];
  let nonBlank = 0;
  let totalChars = 0;
  let lastIncludedLineIdx = 0;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (trimmed.length === 0) continue;

    preamble.push(line);
    lastIncludedLineIdx = i;
    nonBlank += 1;
    totalChars += line.length;
    if (nonBlank >= 30 || totalChars >= 1200) break;
  }

  const sections: string[] = [];
  sections.push(`File: ${filePath}`);
  if (metadata.imports.length > 0) {
    sections.push(`Imports: ${metadata.imports.join(", ")}`);
  }
  if (metadata.exports.length > 0) {
    sections.push(`Exports: ${metadata.exports.join(", ")}`);
  }
  if (metadata.comments.length > 0) {
    sections.push(`Top comments:\n${metadata.comments.join("\n")}`);
  }
  if (preamble.length > 0) {
    sections.push(`Preamble:\n${preamble.join("\n")}`);
  }
  sections.push("---");
  sections.push("(anchor)");

  const anchorText = sections.join("\n\n");
  const approxEndLine = Math.min(
    lines.length - 1,
    Math.max(0, lastIncludedLineIdx),
  );

  return {
    content: anchorText,
    startLine: 0,
    endLine: approxEndLine,
    type: "block",
    context: [`File: ${filePath}`, "Anchor"],
    chunkIndex: -1,
    isAnchor: true,
  };
}

export class TreeSitterChunker {
  private parser: TreeSitterParser | null = null;
  private languages: Map<string, TreeSitterLanguage | null> = new Map();
  private initialized = false;

  // Tuned for speed: Fill the context window (512 tokens) more aggressively.
  private readonly MAX_CHUNK_LINES = CONFIG.MAX_CHUNK_LINES;
  private readonly MAX_CHUNK_CHARS = CONFIG.MAX_CHUNK_CHARS;
  private readonly OVERLAP_CHARS = 200;
  // Minimum distance between content-defined cuts, as a fraction of the
  // chunk size limit; cuts land about twice this far apart on average.
  private CUT_WINDOW = 0.45;

  async init() {
    if (this.initialized) return;
    try {
      const wasmLocator = resolveTreeSitterWasmLocator();
      await Parser.init({
        locator: wasmLocator,
      });
      this.parser = new Parser() as TreeSitterParser;
    } catch (_err) {
      console.warn(
        "⚠️  Offline mode: Semantic search quality reduced (Tree-Sitter unavailable)",
      );
      this.parser = null;
    }

    if (!fs.existsSync(GRAMMARS_DIR)) {
      fs.mkdirSync(GRAMMARS_DIR, { recursive: true });
    }
    this.initialized = true;
  }

  private async getLanguage(lang: string): Promise<TreeSitterLanguage | null> {
    const cached = this.languages.get(lang);
    if (cached !== undefined) return cached;

    const wasmPath = path.join(GRAMMARS_DIR, `tree-sitter-${lang}.wasm`);
    if (!fs.existsSync(wasmPath)) {
      console.warn(
        `⚠️  Missing grammar for ${lang}. Run 'gmax setup' to download it. Using fallback chunking.`,
      );
      this.languages.set(lang, null);
      return null;
    }

    try {
      const language = Language
        ? ((await Language.load(
            readGrammarWasm(wasmPath),
          )) as TreeSitterLanguage | null)
        : null;
      this.languages.set(lang, language);
      return language;
    } catch {
      this.languages.set(lang, null);
      return null;
    }
  }

  async chunk(
    filePath: string,
    content: string,
    borrowed?: ChunkParse | null,
  ): Promise<ChunkingResult> {
    const parsed =
      borrowed === undefined
        ? await this.parseForChunking(filePath, content)
        : borrowed;

    const docLike = isDocLikeFile(filePath);
    let result: ChunkingResult = {
      chunks: [],
      metadata: { imports: [], exports: [], comments: [] },
    };

    if (parsed) {
      try {
        result = this.buildChunksFromTree(
          filePath,
          content,
          parsed.definitionTypes,
          parsed.grammarName,
          parsed.tree.rootNode,
        );
      } catch {
        result.chunks = [];
      } finally {
        if (borrowed === undefined) parsed.tree.delete();
      }
    }

    if (result.chunks.length === 0) {
      // FIX: Skip fallback chunking for large data files to prevent memory leaks/CPU spikes
      // on massive generated JSON/YAML/XML files.
      const isDataFile = [
        ".json",
        ".yaml",
        ".yml",
        ".xml",
        ".csv",
        ".map",
      ].includes(path.extname(filePath).toLowerCase());
      // 100KB limit for data files that don't have tree-sitter support or failed to parse
      const LARGE_DATA_FILE_LIMIT = 100 * 1024;

      if (isDataFile && content.length > LARGE_DATA_FILE_LIMIT) {
        // Return empty result for large data files
      } else {
        result.chunks = this.fallbackChunk(content, filePath);
      }
    }

    if (docLike) {
      result.chunks = result.chunks.map((c) => ({ ...c, role: "DOCS" }));
    }

    // Split chunks if too big
    result.chunks = result.chunks.flatMap((c) => this.splitIfTooBig(c));

    for (const c of result.chunks) {
      c.content = repairLoneSurrogates(c.content);
    }

    // Post-process: extract property function names from chunks.
    // Catches resolver patterns like `posTableTurnReport: withAuth(scope, async (args) => {`
    const PROP_FN_RE =
      /^\s*(\w+)\s*:\s*(?:async\s+)?(?:function\b|\(|[A-Za-z_]\w*\()/gm;
    for (const c of result.chunks) {
      if (c.definedSymbols && c.content.length > 100) {
        const extra: string[] = [];
        let m: RegExpExecArray | null;
        // biome-ignore lint/suspicious/noAssignInExpressions: idiomatic regex exec loop
        while ((m = PROP_FN_RE.exec(c.content)) !== null) {
          const name = m[1];
          if (name.length > 1 && !c.definedSymbols.includes(name)) {
            extra.push(name);
          }
        }
        PROP_FN_RE.lastIndex = 0;
        if (extra.length > 0) {
          // Create a new array to avoid shared references from splitIfTooBig
          c.definedSymbols = [...c.definedSymbols, ...extra];
        }
      }
    }

    // Post-process: extract JSX component references from all chunks (including blocks).
    // Block chunks from test files miss JSX because extractRefs only runs on definition chunks.
    const JSX_RE = /<([A-Z][A-Za-z0-9_.]*)/g;
    for (const c of result.chunks) {
      if (!c.referencedSymbols) c.referencedSymbols = [];
      const existing = new Set(c.referencedSymbols);
      let jm: RegExpExecArray | null;
      const jsxRefs: string[] = [];
      // biome-ignore lint/suspicious/noAssignInExpressions: idiomatic regex exec loop
      while ((jm = JSX_RE.exec(c.content)) !== null) {
        // Extract base component name (e.g., "Foo" from "Foo.Bar")
        const full = jm[1];
        const base = full.split(".")[0];
        if (!existing.has(base)) {
          existing.add(base);
          jsxRefs.push(base);
        }
      }
      JSX_RE.lastIndex = 0;
      if (jsxRefs.length > 0) {
        c.referencedSymbols = [...c.referencedSymbols, ...jsxRefs];
      }
    }

    return result;
  }

  /** Returns the owned tree, or null when this input needs fallback chunking. */
  async parseForChunking(
    filePath: string,
    content: string,
  ): Promise<ChunkParse | null> {
    if (!this.initialized) await this.init();
    const ext = path.extname(filePath);
    if (!this.parser || ext === ".json") return null;

    const language = getLanguageByExtension(ext);
    if (!language?.grammar) return null;
    try {
      const grammar = await this.getLanguage(language.grammar.name);
      if (!grammar) return null;
      this.parser.setLanguage(grammar);
      const tree = this.parser.parse(content);
      if (!tree) return null;
      return {
        tree,
        definitionTypes: language.definitionTypes ?? [],
        grammarName: language.grammar.name,
      };
    } catch {
      return null;
    }
  }

  private buildChunksFromTree(
    filePath: string,
    content: string,
    definitionTypes: string[],
    lang: string,
    root: TreeSitterNode,
  ): ChunkingResult {
    const fileContext = `File: ${filePath}`;
    const chunks: Chunk[] = [];
    const blockChunks: Chunk[] = [];
    let cursorIndex = 0;
    let cursorRow = 0;
    let sawDefinition = false;

    const metadata: FileMetadata = { imports: [], exports: [], comments: [] };

    const isDefType = (t: string) => definitionTypes.includes(t);

    const classify = (node: TreeSitterNode): Chunk["type"] => {
      const t = node.type;
      // Classify strictly by the node's own type; avoid language-wide keyword inference
      if (t.includes("method")) return "method";
      if (t.includes("class")) return "class";
      if (t.includes("interface")) return "interface";
      if (t.includes("type_alias")) return "type_alias";
      if (isDefType(t) || isTopLevelValueDef(node)) return "function";
      return "block";
    };

    const unwrapExport = (node: TreeSitterNode): TreeSitterNode => {
      if (
        node.type === "export_statement" &&
        node.namedChildren &&
        node.namedChildren.length > 0
      ) {
        // Decorators before `export` are siblings of the declaration.
        return (
          node.childForFieldName?.("declaration") ??
          node.childForFieldName?.("value") ??
          node.namedChildren.find((child) => child.type !== "decorator") ??
          node
        );
      }
      return node;
    };

    const isTopLevelValueDef = (node: TreeSitterNode): boolean => {
      const t = node.type;
      if (t !== "lexical_declaration" && t !== "variable_declaration")
        return false;
      const parentType = node.parent?.type || "";
      const allowedParents = [
        "program",
        "module",
        "source_file",
        "class_body",
        "export_statement",
      ];
      if (parentType && !allowedParents.includes(parentType)) return false;
      // Exported declarations are part of the API surface, so always index
      // them regardless of RHS shape. Without this, files whose only export
      // is `export const typeDefs = gql\`...\`` (template literals, object
      // literals, or non-PascalCase consts) had no defined_symbols entry
      // and peek/extract returned "Symbol not found".
      if (
        parentType === "export_statement" ||
        parentType === "export_declaration"
      ) {
        return true;
      }
      const text = node.text || "";
      if (text.includes("=>")) return true;
      if (text.includes("function ")) return true;
      if (text.includes("class ")) return true;
      if (/(?:^|\n)\s*(?:export\s+)?const\s+[A-Z0-9_]+\s*=/.test(text))
        return true;
      return false;
    };

    const getNodeName = (node: TreeSitterNode): string | null => {
      const byField = (field: string) => {
        const child =
          typeof node.childForFieldName === "function"
            ? node.childForFieldName(field)
            : null;
        if (child?.text) return String(child.text);
        return null;
      };

      const fieldNames = ["name", "property", "identifier"];
      for (const field of fieldNames) {
        const name = byField(field);
        if (name) return name;
      }

      const identifierChild = (node.namedChildren ?? []).find((c) =>
        [
          "identifier",
          "property_identifier",
          "type_identifier",
          "field_identifier",
          "simple_identifier", // Swift, Kotlin
          "word", // Bash
        ].includes(c.type),
      );
      if (identifierChild?.text) return String(identifierChild.text);

      for (const child of node.namedChildren ?? []) {
        if (child.type === "variable_declarator") {
          const idChild = (child.namedChildren ?? []).find((c) =>
            ["identifier", "property_identifier", "type_identifier"].includes(
              c.type,
            ),
          );
          if (idChild?.text) return String(idChild.text);
        }
      }

      const match = (node.text || "").match(
        /(?:class|function)\s+([A-Za-z0-9_$]+)/,
      );
      if (match?.[1]) return match[1];

      const varMatch = (node.text || "").match(
        /(?:const|let|var)\s+([A-Za-z0-9_$]+)/,
      );
      if (varMatch?.[1]) return varMatch[1];

      return null;
    };

    const labelForNode = (node: TreeSitterNode): string | null => {
      const name = getNodeName(node);
      const t = node.type;
      if (t.includes("class")) return `Class: ${name ?? "<anonymous class>"}`;
      if (t.includes("method"))
        return `Method: ${name ?? "<anonymous method>"}`;
      if (t.includes("interface"))
        return `Interface: ${name ?? "<anonymous interface>"}`;
      if (t.includes("type_alias"))
        return `Type: ${name ?? "<anonymous type>"}`;
      if (t.includes("function"))
        return `Function: ${name ?? "<anonymous function>"}`;
      if (isTopLevelValueDef(node))
        return `Function: ${name ?? "<anonymous function>"}`;
      return name ? `Symbol: ${name}` : null;
    };

    const getDocstring = (node: TreeSitterNode): string | undefined => {
      const comments: string[] = [];
      let current = node.previousSibling;
      while (current) {
        const t = current.type;
        if (t.includes("comment")) {
          comments.unshift(current.text);
          current = current.previousSibling;
        } else if (current.text.trim().length === 0) {
          // whitespace
          current = current.previousSibling;
        } else {
          break;
        }
      }
      return comments.length > 0 ? comments.join("\n") : undefined;
    };

    const visit = (node: TreeSitterNode, stack: string[]) => {
      // Metadata extraction
      if (
        node.type === "import_statement" ||
        node.type === "import_declaration" ||
        node.type === "import_header" // Kotlin
      ) {
        metadata.imports.push(node.text.trim());
      } else if (
        node.type === "export_statement" ||
        node.type === "export_declaration"
      ) {
        // Extract exported identifier
        const effective = unwrapExport(node);
        const name = getNodeName(effective);
        if (name) {
          metadata.exports.push(name);
        }
      } else if (node.type.includes("comment")) {
        if (node.startPosition.row < 10) {
          // Only top comments
          metadata.comments.push(node.text.trim());
        }
      }

      const effective = unwrapExport(node);
      const isDefinition =
        isDefType(effective.type) || isTopLevelValueDef(effective);
      let nextStack = stack;

      if (isDefinition) {
        sawDefinition = true;
        const label = labelForNode(effective);
        const context = [...stack, ...(label ? [label] : [])];

        const docstring = getDocstring(node);

        // Calculate complexity
        const getComplexity = (n: TreeSitterNode): number => {
          let complexity = 1;
          const complexTypes = [
            "if_statement",
            "for_statement",
            "while_statement",
            "switch_statement",
            "catch_clause",
            "conditional_expression",
            "binary_expression", // simplistic, but counts logical ops usually
          ];

          const countComplexity = (curr: TreeSitterNode) => {
            if (complexTypes.includes(curr.type)) {
              if (curr.type === "binary_expression") {
                const op = curr.childForFieldName
                  ? curr.childForFieldName("operator")
                  : null;
                if (["&&", "||", "??"].includes(op?.text || "")) {
                  complexity++;
                }
              } else {
                complexity++;
              }
            }
            for (const child of curr.namedChildren ?? []) {
              countComplexity(child);
            }
          };
          countComplexity(n);
          return complexity;
        };

        const complexity = getComplexity(effective);

        // Check if exported
        const name = getNodeName(effective);
        const isExported = name ? metadata.exports.includes(name) : false;

        // Extract symbols
        const definedSymbols: string[] = [];
        if (name) definedSymbols.push(name);

        const referencedSymbols: string[] = [];
        // Reduce a constructor / instanceof operand to a simple symbol name:
        // bare identifier -> its text; `ns.ClassName` member -> the rightmost
        // property (`ClassName`). Returns null for shapes we can't name.
        const simpleRefName = (node: TreeSitterNode | null): string | null => {
          if (!node) return null;
          if (node.type === "member_expression") {
            const prop = node.childForFieldName
              ? node.childForFieldName("property")
              : null;
            return prop?.text ?? null;
          }
          return node.text ?? null;
        };
        const addRef = (name: string | null | undefined) => {
          if (name && !referencedSymbols.includes(name)) {
            referencedSymbols.push(name);
          }
        };
        // Type-position references go in a SEPARATE list so they never inflate
        // referencedSymbols.length (which drives role classification below and
        // the search structural boost). Navigation consumers union the two.
        const typeReferencedSymbols: string[] = [];
        const addTypeRef = (n: string | null | undefined) => {
          if (n && !typeReferencedSymbols.includes(n)) {
            typeReferencedSymbols.push(n);
          }
        };
        // Member-call names (`obj.method()`), recorded additively alongside
        // referencedSymbols (see Chunk.memberReferencedSymbols). Deduped, like
        // type refs — a future resolver queries membership, not occurrence count.
        const memberReferencedSymbols: string[] = [];
        const addMemberRef = (n: string | null | undefined) => {
          if (n && !memberReferencedSymbols.includes(n)) {
            memberReferencedSymbols.push(n);
          }
        };
        // Leaf identifier node types across grammars (a bare name with no
        // named children — `ErrorCodes`, not `a.ErrorCodes`).
        const LEAF_ID_TYPES = new Set([
          "identifier",
          "type_identifier",
          "constant", // Ruby
          "name", // PHP
          "simple_identifier", // Kotlin, Swift
          "property_identifier",
          "field_identifier", // Go
        ]);
        const isLeafId = (n: TreeSitterNode | null): boolean =>
          !!n &&
          LEAF_ID_TYPES.has(n.type) &&
          (n.namedChildren?.length ?? 0) === 0;
        const firstNamed = (n: TreeSitterNode): TreeSitterNode | null =>
          (n.namedChildren ?? [])[0] ?? null;
        // Resolve the type name out of an instantiation node (`new Foo`,
        // `Foo{}`, `new Foo()`), preferring an explicit `type` field and
        // falling back to the first named child (qualified names reduce to
        // their rightmost segment via simpleRefName).
        const instantiatedTypeName = (n: TreeSitterNode): string | null => {
          const typed =
            (n.childForFieldName ? n.childForFieldName("type") : null) ??
            firstNamed(n);
          if (!typed) return null;
          if (isLeafId(typed)) return typed.text;
          return simpleRefName(typed);
        };
        // First `type_identifier` reachable directly or via a `user_type`
        // wrapper — covers Java `instanceof_expression` and Kotlin/Swift
        // `check_expression` (`x is T`).
        const firstTypeIdent = (n: TreeSitterNode): string | null => {
          for (const c of n.namedChildren ?? []) {
            if (c.type === "type_identifier") return c.text;
            if (c.type === "user_type") {
              const t = (c.namedChildren ?? []).find(
                (x) => x.type === "type_identifier",
              );
              if (t?.text) return t.text;
            }
          }
          return null;
        };
        // Member / scope access node types, one per grammar. We capture the
        // head (object/scope) only when it is a Capitalized leaf identifier,
        // so `ErrorCodes.VALIDATION` / `ErrorCodes::NOT_FOUND` yield an edge
        // to `ErrorCodes` while `this.x` / `req.body` / lowercase locals do not.
        const MEMBER_ACCESS_TYPES = new Set([
          "member_expression", // TS/JS
          "attribute", // Python
          "selector_expression", // Go
          "field_access", // Java
          "member_access_expression", // C#
          "scoped_identifier", // Rust
          "scope_resolution", // Ruby
          "navigation_expression", // Kotlin, Swift
          "field_expression", // Scala
          "class_constant_access_expression", // PHP
        ]);
        // Instantiation node types whose first/`type` child names a type.
        const INSTANTIATION_TYPES = new Set([
          "object_creation_expression", // Java, C#, PHP
          "composite_literal", // Go
          "struct_expression", // Rust
          "instance_expression", // Scala
        ]);
        // Harvest Capitalized type names out of an annotation subtree, for the
        // grammars whose type names are NOT `type_identifier` nodes (so Shape 4
        // can't see them): Python/C# spell them `identifier`, PHP spells them
        // `name`. We walk the WHOLE subtree and keep every Capitalized leaf of
        // those kinds — safe because we only ever enter from a type position (a
        // `type` / `return_type` / `returns` field, or a base/heritage list).
        // Excludes the chunk's own name; lowercase builtins (`list`, `int`,
        // `string`) and non-name leaves (`predefined_type`, `string_content`
        // in `Literal["x"]`) fall out via the kind + Capitalized gates.
        const TYPE_NAME_LEAF_TYPES = new Set(["identifier", "name"]);
        const harvestTypeLeaves = (node: TreeSitterNode | null) => {
          if (!node) return;
          if ((node.namedChildren?.length ?? 0) === 0) {
            if (
              TYPE_NAME_LEAF_TYPES.has(node.type) &&
              /^[A-Z]/.test(node.text) &&
              node.text !== name
            ) {
              addTypeRef(node.text);
            }
            return;
          }
          for (const c of node.namedChildren ?? []) harvestTypeLeaves(c);
        };
        const extractRefs = (n: TreeSitterNode) => {
          // Handle JS/TS (call_expression), Python (call), Lua (function_call)
          if (
            n.type === "call_expression" ||
            n.type === "call" ||
            n.type === "function_call"
          ) {
            const func = n.childForFieldName
              ? n.childForFieldName("function")
              : null;
            if (func) {
              let funcName = func.text;
              let isMemberCall = false;

              // Handle member access (obj.method) to extract just 'method'
              if (func.type === "member_expression") {
                // JS/TS: object.property
                const prop = func.childForFieldName
                  ? func.childForFieldName("property")
                  : null;
                if (prop) {
                  funcName = prop.text;
                  isMemberCall = true;
                }
              } else if (func.type === "attribute") {
                // Python: object.attribute
                const attr = func.childForFieldName
                  ? func.childForFieldName("attribute")
                  : null;
                if (attr) {
                  funcName = attr.text;
                  isMemberCall = true;
                }
              }

              referencedSymbols.push(funcName);
              // Additive: member calls ALSO go here. referencedSymbols is left
              // untouched (no recall loss); this just tags which were members.
              if (isMemberCall) addMemberRef(funcName);
            } else {
              // Swift/Kotlin: call_expression has no "function" field;
              // the callable is a positional child
              const firstChild = (n.namedChildren ?? [])[0];
              if (firstChild) {
                let funcName = firstChild.text;
                let isMemberCall = false;
                if (firstChild.type === "navigation_expression") {
                  const suffix = (firstChild.namedChildren ?? []).find(
                    (c) => c.type === "navigation_suffix",
                  );
                  const methodId = suffix
                    ? (suffix.namedChildren ?? []).find(
                        (c) => c.type === "simple_identifier",
                      )
                    : null;
                  if (methodId) {
                    funcName = methodId.text;
                    isMemberCall = true;
                  }
                }
                referencedSymbols.push(funcName);
                if (isMemberCall) addMemberRef(funcName);
              }
            }
          }
          // JSX elements: <Component /> or <Component>
          if (
            n.type === "jsx_self_closing_element" ||
            n.type === "jsx_opening_element"
          ) {
            const nameChild = (n.namedChildren ?? []).find(
              (c) =>
                c.type === "identifier" ||
                c.type === "member_expression" ||
                c.type === "nested_identifier",
            );
            if (nameChild) {
              // Only capture PascalCase components (skip HTML tags like div, span)
              const name =
                nameChild.type === "member_expression"
                  ? (nameChild.childForFieldName?.("property")?.text ??
                    nameChild.text)
                  : nameChild.text;
              if (name && /^[A-Z]/.test(name)) {
                referencedSymbols.push(name);
              }
            }
          }
          // Identifier-as-value references: edges the call-expression capture
          // above misses. These feed the graph-walk consumers (PPR,
          // `gmax dead <ClassName>`, audit) that need class/enum references,
          // not just method-call names. Node types are grammar-specific but
          // each falls into one of three shapes — instantiation, type-test, or
          // member/scope access — handled uniformly across the 14 grammars.

          // Shape 1 — instantiation: `new ClassName(...)`, `ClassName{...}`.
          if (n.type === "new_expression") {
            // TS/JS — constructor may be qualified (`ns.ClassName`).
            const ctor = n.childForFieldName
              ? n.childForFieldName("constructor")
              : null;
            addRef(simpleRefName(ctor));
          } else if (INSTANTIATION_TYPES.has(n.type)) {
            addRef(instantiatedTypeName(n));
          }

          // Shape 2 — type-test: `x instanceof T`, `x is T`.
          if (n.type === "binary_expression") {
            // TS/JS, PHP — instanceof is a binary operator.
            const op = n.childForFieldName
              ? n.childForFieldName("operator")
              : null;
            if (op?.text === "instanceof") {
              const right = n.childForFieldName
                ? n.childForFieldName("right")
                : null;
              addRef(simpleRefName(right));
            }
          } else if (
            n.type === "instanceof_expression" || // Java
            n.type === "check_expression" // Kotlin, Swift (`x is T`)
          ) {
            addRef(firstTypeIdent(n));
          } else if (n.type === "is_pattern_expression") {
            // C# — `x is BeyondError`: the type sits in a constant_pattern.
            const cp = (n.namedChildren ?? []).find(
              (c) => c.type === "constant_pattern",
            );
            const id = cp ? firstNamed(cp) : null;
            if (isLeafId(id) && id && /^[A-Z]/.test(id.text)) addRef(id.text);
          }

          // Shape 3 — member / scope access: `ErrorCodes.MEMBER`,
          // `ErrorCodes::MEMBER`. Capitalized head only (skip `this.x`).
          if (MEMBER_ACCESS_TYPES.has(n.type)) {
            const head = firstNamed(n);
            if (head && isLeafId(head) && /^[A-Z]/.test(head.text)) {
              addRef(head.text);
            }
          }

          // Shape 4 — type-position reference (TS/TSX): `: T`, `<T>`, `T[]`,
          // `as T`, `interface X extends T`, type aliases. TS uses a distinct
          // `type_identifier` node for type names (primitives are
          // `predefined_type`, so they never reach here). Capture Capitalized
          // ones, skipping the chunk's own name and any locally-declared type
          // parameter (`<T>` and its uses `value: T`). Constraints
          // (`T extends Foo`) still yield `Foo`. Type list, never referencedSymbols.
          if (
            n.type === "type_identifier" &&
            /^[A-Z]/.test(n.text) &&
            n.text !== name &&
            !declaredTypeParams.has(n.text)
          ) {
            addTypeRef(n.text);
          }

          // Shape 5 — class heritage `class A extends B`: the superclass is an
          // `identifier` (a runtime value), not a `type_identifier`, so Shape 4
          // misses it. `implements I` and `interface X extends Y` use
          // type_identifier and are already covered. Reduce `extends ns.Base`
          // to `Base`; skip type arguments (Shape 4 handles those).
          if (n.type === "extends_clause") {
            for (const c of n.namedChildren ?? []) {
              if (c.type === "type_arguments") continue;
              const sup = simpleRefName(c);
              if (sup && /^[A-Z]/.test(sup) && sup !== name) addTypeRef(sup);
            }
          }

          // Shape 6 — type-position references for grammars whose type names
          // are plain `identifier` / `name` nodes (not `type_identifier`), so
          // Shape 4 can't reach them. Read the annotation off the carrier
          // node's type field and harvest from THAT subtree only — never the
          // node as a whole — so value expressions stay out of the type list.
          // Each grammar is gated by `lang` because the carrier node/field
          // names collide across grammars (`function_definition`,
          // `method_declaration`, `assignment`, …). The other typed grammars
          // (Go/Rust/Java/Kotlin/Scala/Swift) spell type names as
          // `type_identifier` and are already covered by Shape 4.
          if (lang === "python") {
            // `x: Foo`, `-> Bar`, `v: Baz = …`, and `class C(Base)` bases.
            if (
              n.type === "typed_parameter" ||
              n.type === "typed_default_parameter"
            ) {
              harvestTypeLeaves(n.childForFieldName?.("type") ?? null);
            } else if (n.type === "function_definition") {
              harvestTypeLeaves(n.childForFieldName?.("return_type") ?? null);
            } else if (n.type === "assignment") {
              harvestTypeLeaves(n.childForFieldName?.("type") ?? null);
            } else if (n.type === "class_definition") {
              harvestTypeLeaves(n.childForFieldName?.("superclasses") ?? null);
            }
          } else if (lang === "c_sharp") {
            // Method return (`returns`), parameter / property / variable
            // (`type`), and the base/interface list.
            if (
              n.type === "parameter" ||
              n.type === "property_declaration" ||
              n.type === "variable_declaration"
            ) {
              harvestTypeLeaves(n.childForFieldName?.("type") ?? null);
            } else if (n.type === "method_declaration") {
              harvestTypeLeaves(n.childForFieldName?.("returns") ?? null);
            } else if (n.type === "base_list") {
              harvestTypeLeaves(n);
            }
          } else if (lang === "php") {
            // Types are `name` inside `named_type` / `optional_type`.
            // Parameter / property (`type`), function & method return
            // (`return_type`), and the extends / implements clauses.
            if (
              n.type === "simple_parameter" ||
              n.type === "property_declaration"
            ) {
              harvestTypeLeaves(n.childForFieldName?.("type") ?? null);
            } else if (
              n.type === "function_definition" ||
              n.type === "method_declaration"
            ) {
              harvestTypeLeaves(n.childForFieldName?.("return_type") ?? null);
            } else if (
              n.type === "base_clause" ||
              n.type === "class_interface_clause"
            ) {
              harvestTypeLeaves(n);
            }
          }

          for (const child of n.namedChildren ?? []) {
            extractRefs(child);
          }
        };
        // Collect locally-declared type-parameter names (`<T, K>`) so their
        // *uses* (`value: T`) are excluded from type refs, not just their
        // declarations. Chunk-scoped, which matches single-definition chunks.
        const declaredTypeParams = new Set<string>();
        const collectTypeParams = (n: TreeSitterNode) => {
          if (n.type === "type_parameter") {
            const nm = firstNamed(n);
            if (nm?.type === "type_identifier") declaredTypeParams.add(nm.text);
          }
          for (const child of n.namedChildren ?? []) collectTypeParams(child);
        };
        collectTypeParams(effective);
        extractRefs(effective);

        // Classify role
        let role = "IMPLEMENTATION";
        if (isDefinition) role = "DEFINITION";
        if (complexity > 5 && referencedSymbols.length > 5)
          role = "ORCHESTRATION";
        if (effective.type.includes("import")) role = "IMPORT";

        // TS/TSX method decorators are class_body siblings, outside the
        // method_definition span. Keep their route/annotation text with it.
        let startNode = node;
        if (
          (lang === "typescript" || lang === "tsx") &&
          effective.type === "method_definition"
        ) {
          let previous = node.previousSibling;
          while (previous) {
            if (previous.type === "decorator") startNode = previous;
            else if (!previous.type.includes("comment")) break;
            previous = previous.previousSibling;
          }
        }

        chunks.push({
          content:
            startNode === node
              ? node.text
              : content.slice(startNode.startIndex, node.endIndex),
          startLine: startNode.startPosition.row,
          endLine: node.endPosition.row,
          type: classify(effective),
          context,
          docstring,
          complexity,
          isExported,
          definedSymbols,
          referencedSymbols,
          typeReferencedSymbols,
          memberReferencedSymbols,
          role,
          parentSymbol:
            stack.length > 1
              ? stack[stack.length - 1].replace(
                  /^(Class|Method|Function|Interface|Type): /,
                  "",
                )
              : undefined,
        });
        nextStack = context;
      }

      for (const child of effective.namedChildren ?? []) {
        visit(child, nextStack);
      }
    };

    for (const child of root.namedChildren ?? []) {
      visit(child, [fileContext]);

      const effective = unwrapExport(child);
      const isDefinition =
        isDefType(effective.type) || isTopLevelValueDef(effective);

      if (!isDefinition) continue;

      if (child.startIndex > cursorIndex) {
        const gapText = content.slice(cursorIndex, child.startIndex);
        if (gapText.trim().length > 0) {
          blockChunks.push({
            content: gapText,
            startLine: cursorRow,
            endLine: child.startPosition.row,
            type: "block",
            context: [fileContext],
          });
        }
      }

      cursorIndex = child.endIndex;
      cursorRow = child.endPosition.row;
    }

    if (cursorIndex < content.length) {
      const tailText = content.slice(cursorIndex);
      if (tailText.trim().length > 0) {
        blockChunks.push({
          content: tailText,
          startLine: cursorRow,
          endLine: root.endPosition.row,
          type: "block",
          context: [fileContext],
        });
      }
    }

    if (!sawDefinition) return { chunks: [], metadata };

    const combined = [...blockChunks, ...chunks].sort(
      (a, b) => a.startLine - b.startLine || a.endLine - b.endLine,
    );
    return { chunks: combined, metadata };
  }

  /**
   * Restrict a sub-chunk's symbol lists to names that actually occur in its
   * content slice. `{...chunk}` would otherwise copy the parent's full
   * definedSymbols/referencedSymbols into every sub-chunk, fabricating graph
   * edges: each sub-chunk of a large class "defines" the class and
   * "references" everything the class references, so caller/dependent queries
   * return one phantom hit per sub-chunk (verified: 3 real call sites → 66).
   */
  private static scopeSymbolsToContent(sub: Chunk): Chunk {
    const occurs = (s: string): boolean => {
      if (!s) return false;
      if (/^\w+$/.test(s)) {
        return new RegExp(`\\b${s}\\b`).test(sub.content);
      }
      // Names with non-word chars ($foo, a.b) — substring match is the best
      // we can do without a parser; over-keeping is safer than dropping edges.
      return sub.content.includes(s);
    };
    if (sub.definedSymbols) {
      const original = sub.definedSymbols;
      sub.definedSymbols = original.filter(occurs);
      // A mid-body slice defines nothing itself — keep the enclosing
      // definition's name as parentSymbol so graph consumers can attribute
      // the chunk ("Daemon" beats "unknown").
      if (sub.definedSymbols.length === 0 && !sub.parentSymbol && original[0]) {
        sub.parentSymbol = original[0];
      }
    }
    if (sub.referencedSymbols) {
      sub.referencedSymbols = sub.referencedSymbols.filter(occurs);
    }
    if (sub.typeReferencedSymbols) {
      sub.typeReferencedSymbols = sub.typeReferencedSymbols.filter(occurs);
    }
    if (sub.memberReferencedSymbols) {
      sub.memberReferencedSymbols = sub.memberReferencedSymbols.filter(occurs);
    }
    return sub;
  }

  private chunkFits(chars: number, lines: number): boolean {
    return lines <= this.MAX_CHUNK_LINES && chars <= this.MAX_CHUNK_CHARS;
  }

  private splitIfTooBig(chunk: Chunk): Chunk[] {
    const lines = chunk.content.split("\n");
    if (this.chunkFits(chunk.content.length, lines.length)) return [chunk];
    if (lines.length === 1) return this.splitByChars(chunk);

    return this.splitLines(lines).flatMap(([from, to]) => {
      const sub = TreeSitterChunker.scopeSymbolsToContent({
        ...chunk,
        content: lines.slice(from, to).join("\n"),
        startLine: chunk.startLine + from,
        endLine: chunk.startLine + to - 1,
      });
      return sub.content.length > this.MAX_CHUNK_CHARS
        ? this.splitByChars(sub)
        : [sub];
    });
  }

  /**
   * Cut a run of lines into [from, to) segments whose boundaries come from the
   * text itself, so an edit only moves the cuts near it and every other chunk
   * keeps its text and its stored embedding.
   *
   * A line may start a chunk when it is the best-scoring candidate within
   * CUT_WINDOW of it (measured in chunk-size units) and at least CUT_WINDOW
   * from either end of the run. The score ranks markdown headings, then lines
   * after a blank line, then a hash of the line's own text. A segment still
   * over the size limits is split at its best candidate. Only a single line
   * longer than MAX_CHUNK_CHARS comes back over the limit; the caller splits
   * it by characters.
   */
  private splitLines(lines: string[]): Array<[number, number]> {
    const n = lines.length;
    const offset = new Float64Array(n + 1);
    for (let i = 0; i < n; i++) {
      offset[i + 1] =
        offset[i] +
        Math.max(
          (lines[i].length + 1) / this.MAX_CHUNK_CHARS,
          1 / this.MAX_CHUNK_LINES,
        );
    }
    const score = lines.map((_, i) => cutScore(lines, i));
    const segments: Array<[number, number]> = [];

    const fits = (from: number, to: number): boolean => {
      let chars = to - from - 1;
      for (let i = from; i < to; i++) chars += lines[i].length;
      return this.chunkFits(chars, to - from);
    };

    const emit = (from: number, to: number): void => {
      if (to - from > 1 && !fits(from, to)) {
        split(from, to);
        return;
      }
      for (let i = from; i < to; i++) {
        if (lines[i].trim().length > 0) {
          segments.push([from, to]);
          return;
        }
      }
    };

    const split = (from: number, to: number): void => {
      const margin = 0.25;
      let best = -1;
      let bestInside = -1;
      for (let k = from + 1; k < to; k++) {
        if (score[k] < 0) continue;
        if (best < 0 || score[k] > score[best]) best = k;
        const balanced =
          offset[k] - offset[from] >= margin &&
          offset[to] - offset[k] >= margin;
        if (balanced && (bestInside < 0 || score[k] > score[bestInside])) {
          bestInside = k;
        }
      }
      const at =
        bestInside >= 0 ? bestInside : best >= 0 ? best : (from + to) >> 1;
      emit(from, at);
      emit(at, to);
    };

    if (fits(0, n)) {
      emit(0, n);
      return segments;
    }

    const window = this.CUT_WINDOW;
    let start = 0;
    for (let j = 1; j < n; j++) {
      if (score[j] < 0) continue;
      if (offset[j] < window || offset[n] - offset[j] < window) continue;
      let isCut = true;
      for (let k = j - 1; k >= 0 && offset[j] - offset[k] < window; k--) {
        if (score[k] >= score[j]) {
          isCut = false;
          break;
        }
      }
      for (
        let k = j + 1;
        isCut && k < n && offset[k] - offset[j] < window;
        k++
      ) {
        if (score[k] > score[j]) isCut = false;
      }
      if (!isCut) continue;
      emit(start, j);
      start = j;
    }
    emit(start, n);
    return segments;
  }

  private splitByChars(chunk: Chunk): Chunk[] {
    const res: Chunk[] = [];
    const stride = Math.max(1, this.MAX_CHUNK_CHARS - this.OVERLAP_CHARS);

    for (let i = 0; i < chunk.content.length; i += stride) {
      const end = Math.min(i + this.MAX_CHUNK_CHARS, chunk.content.length);
      const sub = chunk.content.slice(i, end);
      if (sub.trim().length === 0) continue;

      const prefixLines = chunk.content.slice(0, i).split("\n").length - 1;
      const subLineCount = sub.split("\n").length;

      res.push(
        TreeSitterChunker.scopeSymbolsToContent({
          ...chunk,
          content: sub,
          startLine: chunk.startLine + prefixLines,
          endLine: chunk.startLine + prefixLines + subLineCount - 1,
        }),
      );
    }

    return res;
  }

  private fallbackChunk(content: string, filePath: string): Chunk[] {
    const lines = content.split("\n");
    const context = [`File: ${filePath}`];
    return this.splitLines(lines).map(([from, to]) => ({
      content: lines.slice(from, to).join("\n"),
      startLine: from,
      endLine: to - 1,
      type: "block",
      context,
    }));
  }
}

const HEADING_RE = /^(#{1,6})\s/;

function lineHash(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

/**
 * How good a place line i is to start a chunk, from its own text and whether
 * the line before it is blank: headings by level, then paragraph and
 * statement starts after a blank line, then a hash so dense runs still get
 * stable cut points. -1 means never (a blank line).
 */
function cutScore(lines: string[], i: number): number {
  const line = lines[i];
  const text = line.trim();
  if (text.length === 0) return -1;
  const heading = HEADING_RE.exec(line);
  let rank = 0;
  if (heading) rank = 10 - heading[1].length;
  else if (i > 0 && lines[i - 1].trim().length === 0) {
    rank = /^\S/.test(line) ? 3 : 2;
  }
  return rank * 2 ** 32 + lineHash(text);
}
