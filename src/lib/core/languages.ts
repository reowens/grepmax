import { extname } from "node:path";

export interface LanguageDefinition {
  id: string;
  extensions: string[];
  grammar?: {
    name: string;
  } & (
    // sha256 pins the file, so a cached copy with any other hash (an older
    // download or build) is replaced.
    | { url: string; sha256: string }
    // A WASM shipped in the package's grammars/ directory.
    | { bundled: string; sha256: string }
  );
  definitionTypes?: string[];
}

export const LANGUAGES: LanguageDefinition[] = [
  {
    id: "typescript",
    extensions: [".ts"],
    grammar: {
      name: "typescript",
      url: "https://github.com/tree-sitter/tree-sitter-typescript/releases/download/v0.23.2/tree-sitter-typescript.wasm",
      sha256:
        "778025db5a8be0e70f8ccc3671e486dfeddd048c25d9e8a70c26de2e1bf6f97d",
    },
    definitionTypes: [
      "function_declaration",
      "method_definition",
      "class_declaration",
      "interface_declaration",
      "enum_declaration",
      "type_alias_declaration",
    ],
  },
  {
    id: "tsx",
    extensions: [".tsx"],
    grammar: {
      name: "tsx",
      url: "https://github.com/tree-sitter/tree-sitter-typescript/releases/download/v0.23.2/tree-sitter-tsx.wasm",
      sha256:
        "79e5da75ea62855a0cd67177685f0164eac87d5f630b3cbe1e0a099751ad30f8",
    },
    definitionTypes: [
      "function_declaration",
      "method_definition",
      "class_declaration",
      "interface_declaration",
      "enum_declaration",
      "type_alias_declaration",
    ],
  },
  {
    id: "javascript",
    extensions: [".js", ".jsx", ".mjs", ".cjs"],
    grammar: {
      name: "tsx", // Use TSX grammar for JS/JSX to handle modern features
      url: "https://github.com/tree-sitter/tree-sitter-typescript/releases/download/v0.23.2/tree-sitter-tsx.wasm",
      sha256:
        "79e5da75ea62855a0cd67177685f0164eac87d5f630b3cbe1e0a099751ad30f8",
    },
    definitionTypes: [
      "function_declaration",
      "method_definition",
      "class_declaration",
      "interface_declaration",
      "enum_declaration",
      "type_alias_declaration",
    ],
  },
  {
    id: "python",
    extensions: [".py"],
    grammar: {
      name: "python",
      url: "https://github.com/tree-sitter/tree-sitter-python/releases/download/v0.25.0/tree-sitter-python.wasm",
      sha256:
        "16108b50df4ee9a30168794252ab55e7c93bfc5765d7fa0aa3e335752c515f47",
    },
    definitionTypes: ["function_definition", "class_definition"],
  },
  {
    id: "go",
    extensions: [".go"],
    grammar: {
      name: "go",
      url: "https://github.com/tree-sitter/tree-sitter-go/releases/download/v0.25.0/tree-sitter-go.wasm",
      sha256:
        "9504573f352b20be7f2f1911754d710622aedc15afff16d5ed8fb5645681aee7",
    },
    definitionTypes: [
      "function_declaration",
      "method_declaration",
      "type_declaration",
    ],
  },
  {
    id: "rust",
    extensions: [".rs"],
    grammar: {
      name: "rust",
      url: "https://github.com/tree-sitter/tree-sitter-rust/releases/download/v0.24.2/tree-sitter-rust.wasm",
      sha256:
        "24c89bd9252255e4aebbcbd7d2d308bd92c86dd95a130fdc80efa49577b8d738",
    },
    definitionTypes: [
      "function_item",
      "impl_item",
      "trait_item",
      "struct_item",
      "enum_item",
    ],
  },
  {
    id: "cpp",
    extensions: [".cpp", ".hpp", ".cc", ".cxx"],
    grammar: {
      name: "cpp",
      url: "https://github.com/tree-sitter/tree-sitter-cpp/releases/download/v0.23.4/tree-sitter-cpp.wasm",
      sha256:
        "174eb0deb75b2ec7881bcacda9f995648d8e683956e5c2267e69ab6dc503fcbf",
    },
    definitionTypes: [
      "function_definition",
      "class_specifier",
      "struct_specifier",
      "enum_specifier",
      "namespace_definition",
    ],
  },
  {
    id: "c",
    extensions: [".c", ".h"],
    grammar: {
      name: "c",
      url: "https://github.com/tree-sitter/tree-sitter-c/releases/download/v0.24.2/tree-sitter-c.wasm",
      sha256:
        "83e8d7902b9d7f8c7c5cd4bd9acb5c7eb5faf42c09f85546b183964d3b5f48f9",
    },
    definitionTypes: [
      "function_definition",
      "struct_specifier",
      "enum_specifier",
    ],
  },
  {
    id: "java",
    extensions: [".java"],
    grammar: {
      name: "java",
      url: "https://github.com/tree-sitter/tree-sitter-java/releases/download/v0.23.5/tree-sitter-java.wasm",
      sha256:
        "4fdeac4ca6ca089f06c6f7e562abcac1733cd465728cc7031ebb73c2019122c4",
    },
    definitionTypes: [
      "method_declaration",
      "class_declaration",
      "interface_declaration",
      "enum_declaration",
    ],
  },
  {
    id: "c_sharp",
    extensions: [".cs"],
    grammar: {
      name: "c_sharp",
      url: "https://github.com/tree-sitter/tree-sitter-c-sharp/releases/download/v0.24.0/tree-sitter-c_sharp.wasm",
      sha256:
        "e137386fcdfc2562a058f8048c76ab77b0663a318cb62d8026cd4d2e94944231",
    },
    definitionTypes: [
      "method_declaration",
      "class_declaration",
      "interface_declaration",
      "enum_declaration",
      "struct_declaration",
      "namespace_declaration",
    ],
  },
  {
    id: "ruby",
    extensions: [".rb"],
    grammar: {
      name: "ruby",
      url: "https://github.com/tree-sitter/tree-sitter-ruby/releases/download/v0.23.1/tree-sitter-ruby.wasm",
      sha256:
        "09a96427d7c72f0613ed470cd9812223fc4a91d6a9c025c0235cc6bd59ff96f4",
    },
    definitionTypes: ["method", "class", "module"],
  },
  {
    id: "php",
    extensions: [".php"],
    grammar: {
      name: "php",
      url: "https://github.com/tree-sitter/tree-sitter-php/releases/download/v0.25.2/tree-sitter-php.wasm",
      sha256:
        "481279390e8643a5072d86662c393961102ee97f69feaedf34082a3a88f223ec",
    },
    definitionTypes: [
      "function_definition",
      "method_declaration",
      "class_declaration",
      "interface_declaration",
    ],
  },
  {
    id: "swift",
    extensions: [".swift"],
    grammar: {
      name: "swift",
      // tree-sitter-swift 0.7.4 has no release WASM; NOTICE says how this one
      // was built from the 0.7.4 crate.
      bundled: "tree-sitter-swift.wasm",
      sha256:
        "a27a5ac9039a3b44729f3d4da146c13ba3825725b29f043328725452156bfd83",
    },
    definitionTypes: [
      "function_declaration",
      "class_declaration", // covers class, struct, enum, actor
      "protocol_declaration",
    ],
  },
  {
    id: "kotlin",
    extensions: [".kt", ".kts"],
    grammar: {
      name: "kotlin",
      url: "https://github.com/fwcd/tree-sitter-kotlin/releases/download/0.3.8/tree-sitter-kotlin.wasm",
      sha256:
        "c624e7443b371c28adc5d81674e73067564c12555ebe3ed96a6c8db814b7602d",
    },
    definitionTypes: [
      "function_declaration",
      "class_declaration", // covers class, interface, enum class
      "object_declaration", // object singletons, companion objects
    ],
  },
  {
    id: "scala",
    extensions: [".scala", ".sc"],
    grammar: {
      name: "scala",
      url: "https://github.com/tree-sitter/tree-sitter-scala/releases/download/v0.26.14/tree-sitter-scala.wasm",
      sha256:
        "ad2a586a7f8d0ef83b4d2d51bbb06ab1e79e509bc2c81c8accb78f25fa295f3b",
    },
    definitionTypes: [
      "function_definition",
      "class_definition",
      "object_definition",
      "trait_definition",
    ],
  },
  {
    id: "lua",
    extensions: [".lua"],
    grammar: {
      name: "lua",
      url: "https://github.com/tree-sitter-grammars/tree-sitter-lua/releases/download/v0.5.0/tree-sitter-lua.wasm",
      sha256:
        "df08a1704e504c70b8dba4a3e6f8e0c99a4fb94e1b1693d2969f53141d09f0d4",
    },
    definitionTypes: ["function_declaration"],
  },
  {
    id: "json",
    extensions: [".json"],
    grammar: {
      name: "json",
      url: "https://github.com/tree-sitter/tree-sitter-json/releases/download/v0.24.8/tree-sitter-json.wasm",
      sha256:
        "d2119fb98d5912719b13f9458574f8608d2d29dfbe45f6be1f860ea1fe2a2405",
    },
    definitionTypes: ["pair"],
  },
  {
    id: "markdown",
    extensions: [".md", ".mdx"],
  },
  {
    id: "yaml",
    extensions: [".yml", ".yaml"],
  },
  {
    id: "css",
    extensions: [".css"],
  },
  {
    id: "html",
    extensions: [".html"],
  },
  {
    id: "bash",
    extensions: [".sh"],
    grammar: {
      name: "bash",
      url: "https://github.com/tree-sitter/tree-sitter-bash/releases/download/v0.25.1/tree-sitter-bash.wasm",
      sha256:
        "8292919c88a0f7d3fb31d0cd0253ca5a9531bc1ede82b0537f2c63dd8abe6a7a",
    },
    definitionTypes: ["function_definition"],
  },
];

export function getLanguageByExtension(
  ext: string,
): LanguageDefinition | undefined {
  const normalized = ext.toLowerCase();
  return LANGUAGES.find((lang) => lang.extensions.includes(normalized));
}

// ---------------------------------------------------------------------------
// Language families — for cross-language phantom-edge suppression
// ---------------------------------------------------------------------------

// The shared LanceDB table holds every language's chunks, scoped only by path.
// A bare-name call-graph match (`array_contains(referenced_symbols, 'render')`)
// therefore cross-connects a `render` defined in Python to a `render` referenced
// in TSX. To suppress those phantom edges we collapse languages that genuinely
// share a call namespace into one "family" and only keep edges within it.
// Languages absent from this map are their own family (their `id`). The grouping
// is deliberately conservative: only languages that directly call across one
// another are merged, so a real cross-file edge is never dropped.
const LANGUAGE_FAMILIES: Record<string, string> = {
  // JS/TS ecosystem — these freely import and call across one another.
  typescript: "js_ts",
  tsx: "js_ts",
  javascript: "js_ts",
  // C and C++ share headers and C++ calls into C.
  c: "c_cpp",
  cpp: "c_cpp",
};

/** The call-namespace family for a language id (defaults to the id itself). */
export function languageFamily(langId: string): string {
  return LANGUAGE_FAMILIES[langId] ?? langId;
}

/**
 * The language family for a file path, or null when the extension is unknown or
 * absent. Null means "unclassifiable, do not filter" — callers must keep edges
 * they can't classify and only drop edges whose family is known *and* differs.
 */
export function languageFamilyForPath(path: string): string | null {
  const ext = extname(path).toLowerCase();
  if (!ext) return null;
  const lang = getLanguageByExtension(ext);
  return lang ? languageFamily(lang.id) : null;
}

export function getGrammarUrl(grammarName: string): string | undefined {
  const lang = LANGUAGES.find((l) => l.grammar?.name === grammarName);
  return lang?.grammar && "url" in lang.grammar ? lang.grammar.url : undefined;
}
