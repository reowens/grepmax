// Tree-sitter grammars are normally downloaded by `gmax setup` on first run.
// In CI (and on a dev machine that hasn't run setup yet), they're absent, so
// TreeSitterChunker silently falls back to a chunker that doesn't extract
// definedSymbols — and tests like tests/chunking.test.ts fail. With
// upgrade: false, ensureGrammars only fills in missing grammars and never
// replaces one already cached at ~/.gmax/grammars/, so a test run does not
// change the grammars a live gmax install is using.
import { ensureGrammars } from "../src/lib/index/grammar-loader";

export default async function globalSetup(): Promise<void> {
  await ensureGrammars(() => {}, {
    silent: true,
    strict: true,
    upgrade: false,
  });
}
