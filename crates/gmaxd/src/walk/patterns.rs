//! `src/lib/index/ignore-patterns.ts`, `INDEXABLE_EXTENSIONS` and
//! `MAX_FILE_SIZE_BYTES` from `src/config.ts`, and `ROOT_IGNORE_PATTERNS`
//! from `src/lib/index/file-policy.ts`.

pub const MAX_FILE_SIZE_BYTES: u64 = 1024 * 1024 * 2;
/// The size limit for a PDF, an opt-in type (`!*.pdf`) whose text is
/// extracted page by page (`crate::pdf`), not read as source.
pub const MAX_PDF_BYTES: u64 = 16 * 1024 * 1024;

pub const GENERATED_SOURCE_PATTERNS: &[&str] = &[
    "**/__generated__/**",
    "**/Generated/**",
    "*.graphql.swift",
    "*.pb.go",
    "*.pb.cc",
    "*.pb.h",
    "*_pb2.py",
    "*_pb2.pyi",
    "*_pb2_grpc.py",
    "*.g.dart",
    "*.freezed.dart",
    "*.gr.dart",
    "*.designer.cs",
    "*.generated.ts",
    "*.generated.tsx",
    "**/gql/graphql.ts",
    "**/gql/gql.ts",
    "**/gql/fragment-masking.ts",
];

const DEFAULT_HEAD: &[&str] = &[
    "*.lock",
    "*.bin",
    "*.ipynb",
    "*.pyc",
    "*.onnx",
    "*.txt",
    "*.log",
    "*.csv",
    "*.eml",
    "*.pdf",
    "node_modules",
    "dist",
    "build",
    ".build",
    "DerivedData",
    "out",
    "target",
    "__pycache__",
    "coverage",
    "venv",
    ".venv",
    "site-packages",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".next",
    ".nuxt",
    ".turbo",
    ".gradle",
    ".m2",
    "vendor",
    "lancedb",
    ".claude",
    ".gmax",
    ".gmax.json",
    "*.min.js",
    "*.min.css",
    "*.map",
    "*.wasm",
];

const DEFAULT_TAIL: &[&str] = &[
    "**/fixtures/**",
    "**/benchmark/**",
    "**/testdata/**",
    "**/__fixtures__/**",
    "**/__snapshots__/**",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "bun.lockb",
    "composer.lock",
    "Cargo.lock",
    "Gemfile.lock",
    ".env",
    ".env.*",
    "*.key",
    "*.pem",
    "*.p12",
    "*.pfx",
    "*.p8",
    "**/.ssh/**",
    "id_rsa",
    "id_ed25519",
    "*.pub",
    "**/.gnupg/**",
    "*.gpg",
    "**/.aws/**",
    "**/.gcloud/**",
    "**/.azure/**",
    "secrets.*",
    "credentials.*",
    ".DS_Store",
    "**/*.tmp.*",
    "**/*.sb-*",
    "**/.idea/**",
    "**/.vscode/**",
    "Thumbs.db",
];

/// `DEFAULT_IGNORE_PATTERNS`, in Node's order.
pub fn default_ignore_patterns() -> Vec<&'static str> {
    let mut v = Vec::new();
    v.extend_from_slice(DEFAULT_HEAD);
    v.extend_from_slice(GENERATED_SOURCE_PATTERNS);
    v.extend_from_slice(DEFAULT_TAIL);
    v
}

/// `ROOT_IGNORE_PATTERNS`: the defaults plus `.git` and `.gmax`.
pub fn root_ignore_patterns() -> Vec<&'static str> {
    let mut v = default_ignore_patterns();
    v.push(".git");
    v.push(".gmax");
    v
}

pub const INDEXABLE_EXTENSIONS: &[&str] = &[
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".py", ".go", ".rs", ".java", ".c", ".cpp", ".cc", ".cxx", ".h",
    ".hpp", ".rb", ".php", ".cs", ".swift", ".kt", ".kts", ".scala", ".sc", ".lua", ".sh", ".sql", ".html", ".css",
    ".dart", ".el", ".clj", ".ex", ".exs", ".m", ".mm", ".f90", ".f95", ".json", ".yaml", ".yml", ".toml", ".xml",
    ".md", ".mdx", ".gitignore", ".dockerfile", "dockerfile", "makefile",
];

/// Text types off by default (each has a default ignore pattern) that a
/// project turns on with a re-include line in its own ignore file, such as
/// `!*.txt` in `.gmaxignore`. Only the type's own default pattern can be
/// overridden; folders and every other default stay ignored.
/// `.pdf` is the one binary type: its pages are extracted (`crate::pdf`).
pub const OPT_IN_EXTENSIONS: &[&str] = &[".txt", ".csv", ".eml", ".pdf"];

/// The default patterns `OPT_IN_EXTENSIONS` lifts.
pub const OPT_IN_PATTERNS: &[&str] = &["*.txt", "*.csv", "*.eml", "*.pdf"];

pub fn is_opt_in_file(file_path: &str) -> bool {
    OPT_IN_EXTENSIONS.contains(&super::node_path::extname(file_path).to_lowercase().as_str())
}

/// A PDF by extension, any case.
pub fn is_pdf(file_path: &str) -> bool {
    super::node_path::extname(file_path).eq_ignore_ascii_case(".pdf")
}

/// The largest file of this type that is read: `MAX_PDF_BYTES` for a PDF,
/// `MAX_FILE_SIZE_BYTES` for everything else.
pub fn max_file_bytes(file_path: &str) -> u64 {
    if is_pdf(file_path) { MAX_PDF_BYTES } else { MAX_FILE_SIZE_BYTES }
}

/// `isIndexableFile(filePath, size)` with the size known. Opt-in types pass
/// here; the project's file policy decides whether they are wanted.
pub fn is_indexable_file(file_path: &str, size: u64) -> bool {
    let ext = super::node_path::extname(file_path).to_lowercase();
    let base = super::node_path::basename(file_path).to_lowercase();
    if !INDEXABLE_EXTENSIONS.contains(&ext.as_str())
        && !INDEXABLE_EXTENSIONS.contains(&base.as_str())
        && !OPT_IN_EXTENSIONS.contains(&ext.as_str())
    {
        return false;
    }
    size > 0 && size <= max_file_bytes(file_path)
}

/// `isIndexableFile(filePath)` with no size: Node stats the path, and a
/// failed stat answers false.
pub fn is_indexable_path(file_path: &str) -> bool {
    match std::fs::metadata(file_path) {
        Ok(m) => is_indexable_file(file_path, m.len()),
        Err(_) => false,
    }
}
