import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { excluded, STORE_MARKER } from "../utils/store-policy";

// Shared with walk/private.rs. A marker is an exclusion, never permission
// to create a vault. Check both spellings even for a symlinked project root.
export const PRIVATE_MARKER = ".gmax-private";
export const PRIVATE_REFUSAL = "Ordinary indexing refused by private root policy.";

// Walks preserve rows on I/O errors. Entry points and queued writes refuse
// the operation when policy cannot be read.
export function privateRootExcluded(
  dir: string,
  canonical: string,
  home = os.homedir(),
): boolean {
  if (!path.isAbsolute(home)) throw new Error(PRIVATE_REFUSAL);
  const privateRoots = path.join(home, ".gmax", "private-roots");
  const stores = path.join(home, ".gmax", "protected-stores");
  const blocked = (root: string) =>
    excluded(root, privateRoots, PRIVATE_MARKER) ||
    excluded(root, stores, STORE_MARKER);
  try {
    return blocked(dir) || (dir !== canonical && blocked(canonical));
  } catch {
    throw new Error(PRIVATE_REFUSAL);
  }
}

export function privateRootBlocked(dir: string): boolean {
  try {
    const absolute = path.resolve(dir);
    let existing = absolute;
    // Preserve the physical prefix if a queued descendant disappeared.
    // A dangling link is an existing entry whose resolution must fail.
    while (!fs.lstatSync(existing, { throwIfNoEntry: false })) {
      const parent = path.dirname(existing);
      if (parent === existing) return true;
      existing = parent;
    }
    const canonical = path.resolve(fs.realpathSync(existing), path.relative(existing, absolute));
    return privateRootExcluded(absolute, canonical);
  } catch {
    return true;
  }
}

export function assertOrdinarySources(paths: Iterable<string>): void {
  const dirs = new Set<string>();
  for (const file of new Set(paths)) {
    const dir = path.dirname(file);
    if (!dirs.has(dir) && privateRootBlocked(dir)) throw new Error(PRIVATE_REFUSAL);
    dirs.add(dir);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (stat && !stat.isFile()) throw new Error(PRIVATE_REFUSAL);
  }
}
