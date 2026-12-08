import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

import { LANGUAGES } from "../core/languages";

export const GRAMMARS_DIR = path.join(os.homedir(), ".gmax", "grammars");

const GRAMMAR_URLS: Record<string, string> = {};
for (const lang of LANGUAGES) {
  if (lang.grammar) {
    GRAMMAR_URLS[lang.grammar.name] = lang.grammar.url;
  }
}

const downloadFile = async (url: string, dest: string) => {
  for (let attempt = 1; attempt <= 3; attempt++) {
    try {
      const response = await fetch(url, {
        headers: { "User-Agent": "gmax" },
        signal: AbortSignal.timeout(30_000),
      });
      if (!response.ok)
        throw new Error(`Failed to download ${url}: HTTP ${response.status}`);
      const arrayBuffer = await response.arrayBuffer();
      fs.writeFileSync(dest, Buffer.from(arrayBuffer));
      return;
    } catch (error) {
      if (attempt === 3) throw error;
      await new Promise((resolve) => setTimeout(resolve, attempt * 500));
    }
  }
};

export async function ensureGrammars(
  log: (msg: string) => void = console.log,
  options?: { silent?: boolean; strict?: boolean },
) {
  if (!fs.existsSync(GRAMMARS_DIR)) {
    fs.mkdirSync(GRAMMARS_DIR, { recursive: true });
  }

  const silent = options?.silent ?? false;
  const failed: string[] = [];

  for (const [lang, url] of Object.entries(GRAMMAR_URLS)) {
    const dest = path.join(GRAMMARS_DIR, `tree-sitter-${lang}.wasm`);
    if (fs.existsSync(dest)) {
      // Skip logging if silent mode (grammars already exist)
      if (!silent) {
        log(`✓ Grammar: ${lang}`);
      }
    } else {
      // Always show download progress, even in silent mode
      if (log === console.log) {
        process.stdout.write(`⬇ Downloading ${lang} grammar... `);
      } else {
        log(`⬇ Downloading ${lang} grammar...`);
      }

      try {
        await downloadFile(url, dest);
        if (log === console.log) {
          console.log("Done");
        } else {
          log(`Downloaded ${lang} grammar`);
        }
      } catch (err) {
        failed.push(lang);
        if (log === console.log) {
          console.log("Failed");
        }
        console.error(`  Error downloading ${lang}:`, err);
      }
    }
  }
  if (options?.strict && failed.length)
    throw new Error(
      `Required grammars could not be downloaded: ${failed.join(", ")}`,
    );
}

/**
 * Reads a grammar's WASM bytes for `Language.load`.
 *
 * tree-sitter-swift 0.7.1 creates its scanner state with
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
