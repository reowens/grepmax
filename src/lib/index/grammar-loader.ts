import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import { LANGUAGES, type LanguageDefinition } from "../core/languages";

export const GRAMMARS_DIR = path.join(os.homedir(), ".gmax", "grammars");

// The package's grammars/ directory; this file sits three levels below the
// package root in both src/ and dist/.
const BUNDLED_GRAMMARS_DIR = path.resolve(__dirname, "../../../grammars");

type Grammar = NonNullable<LanguageDefinition["grammar"]>;

const GRAMMARS = new Map<string, Grammar>();
for (const lang of LANGUAGES) {
  if (lang.grammar) GRAMMARS.set(lang.grammar.name, lang.grammar);
}

const sha256 = (bytes: Uint8Array) =>
  createHash("sha256").update(bytes).digest("hex");

const downloadFile = async (url: string): Promise<Uint8Array> => {
  for (let attempt = 1; ; attempt++) {
    try {
      const response = await fetch(url, {
        headers: { "User-Agent": "gmax" },
        signal: AbortSignal.timeout(30_000),
      });
      if (!response.ok)
        throw new Error(`Failed to download ${url}: HTTP ${response.status}`);
      return new Uint8Array(await response.arrayBuffer());
    } catch (error) {
      if (attempt === 3) throw error;
      await new Promise((resolve) => setTimeout(resolve, attempt * 500));
    }
  }
};

const fetchGrammar = async (grammar: Grammar): Promise<Uint8Array> => {
  const bytes =
    "bundled" in grammar
      ? new Uint8Array(
          fs.readFileSync(path.join(BUNDLED_GRAMMARS_DIR, grammar.bundled)),
        )
      : await downloadFile(grammar.url);
  if (grammar.sha256 && sha256(bytes) !== grammar.sha256)
    throw new Error(`${grammar.name} grammar does not match its pinned sha256`);
  return bytes;
};

const isCurrent = (dest: string, grammar: Grammar, upgrade: boolean) => {
  if (!fs.existsSync(dest)) return false;
  if (!grammar.sha256 || !upgrade) return true;
  try {
    return sha256(fs.readFileSync(dest)) === grammar.sha256;
  } catch {
    return false;
  }
};

export async function ensureGrammars(
  log: (msg: string) => void = console.log,
  // upgrade: false only fills in missing grammars and never replaces a cached
  // one, for test runs that must not change the user's grammar cache.
  options?: { silent?: boolean; strict?: boolean; upgrade?: boolean },
) {
  if (!fs.existsSync(GRAMMARS_DIR)) {
    fs.mkdirSync(GRAMMARS_DIR, { recursive: true });
  }

  const silent = options?.silent ?? false;
  const upgrade = options?.upgrade ?? true;
  const failed: string[] = [];

  for (const [lang, grammar] of GRAMMARS) {
    const dest = path.join(GRAMMARS_DIR, `tree-sitter-${lang}.wasm`);
    if (isCurrent(dest, grammar, upgrade)) {
      // Skip logging if silent mode (grammars already exist)
      if (!silent) {
        log(`✓ Grammar: ${lang}`);
      }
      continue;
    }
    // Always show install progress, even in silent mode. A cached file with
    // the wrong hash is an older version and is replaced.
    const verb = fs.existsSync(dest)
      ? "Updating"
      : "bundled" in grammar
        ? "Installing"
        : "Downloading";
    if (log === console.log) {
      process.stdout.write(`⬇ ${verb} ${lang} grammar... `);
    } else {
      log(`⬇ ${verb} ${lang} grammar...`);
    }

    try {
      const bytes = await fetchGrammar(grammar);
      const tmp = `${dest}.${process.pid}.tmp`;
      fs.writeFileSync(tmp, bytes);
      fs.renameSync(tmp, dest);
      if (log === console.log) {
        console.log("Done");
      } else {
        log(`Installed ${lang} grammar`);
      }
    } catch (err) {
      failed.push(lang);
      if (log === console.log) {
        console.log("Failed");
      }
      console.error(`  Error installing ${lang}:`, err);
    }
  }
  if (options?.strict && failed.length)
    throw new Error(
      `Required grammars could not be installed: ${failed.join(", ")}`,
    );
}

/**
 * Reads a grammar's WASM bytes for `Language.load`.
 *
 * tree-sitter-swift 0.7.1 (still cached by older installs that have not run
 * ensureGrammars since) creates its scanner state with
 * `calloc(0, sizeof(state))`. That clears nothing, so once the WASM heap has
 * been reused a new scanner starts with leftover bytes as its raw-string hash
 * count and misparses `#if` blocks and raw strings for the rest of the parse.
 * Upstream changed the call to `calloc(1, ...)`; the same byte is changed here
 * in any scanner create function whose whole body is that call.
 */
export function readGrammarWasm(wasmPath: string): Uint8Array {
  const bytes = new Uint8Array(fs.readFileSync(wasmPath));
  fixZeroCountScannerCalloc(bytes);
  return bytes;
}

function fixZeroCountScannerCalloc(bytes: Uint8Array): boolean {
  let pos = 8;
  const leb = () => {
    let result = 0;
    let shift = 0;
    let byte: number;
    do {
      byte = bytes[pos++];
      result |= (byte & 0x7f) << shift;
      shift += 7;
    } while (byte & 0x80);
    return result >>> 0;
  };
  const name = () => {
    const length = leb();
    pos += length;
    return Buffer.from(bytes.subarray(pos - length, pos)).toString("utf8");
  };

  let importedFunctions = 0;
  let calloc = -1;
  while (pos < bytes.length) {
    const id = bytes[pos++];
    const end = leb() + pos;
    if (id === 2) {
      const count = leb();
      for (let i = 0; i < count; i++) {
        const field = `${name()}.${name()}`;
        const kind = bytes[pos++];
        if (kind === 0) {
          leb();
          if (field === "env.calloc") calloc = importedFunctions;
          importedFunctions++;
        } else if (kind === 1 || kind === 2) {
          if (kind === 1) pos++;
          const flags = leb();
          leb();
          if (flags & 1) leb();
        } else if (kind === 3) {
          pos += 2;
        } else {
          pos++;
          leb();
        }
      }
    } else if (id === 10) {
      if (calloc < 0 || calloc > 0x7f) return false;
      const count = leb();
      for (let i = 0; i < count; i++) {
        const size = leb();
        const body = pos;
        pos += size;
        // (func (result i32) (call $calloc (i32.const 0) (i32.const N)))
        if (
          size === 8 &&
          bytes[body] === 0x00 &&
          bytes[body + 1] === 0x41 &&
          bytes[body + 2] === 0x00 &&
          bytes[body + 3] === 0x41 &&
          bytes[body + 4] > 0 &&
          bytes[body + 4] < 0x40 &&
          bytes[body + 5] === 0x10 &&
          bytes[body + 6] === calloc &&
          bytes[body + 7] === 0x0b
        ) {
          bytes[body + 2] = 0x01;
          return true;
        }
      }
      return false;
    }
    pos = end;
  }
  return false;
}
