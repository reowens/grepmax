// Shared by standalone hooks and the TypeScript runtime. Keep in sync with
// crates/gmaxd/src/storage/mod.rs. Neither marker grants permission to open.
const { createHash } = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const REFUSAL = "Protected or unavailable Gmax store. Ordinary access refused.";
const ROUTE_ERROR = "Store routing unavailable. Refusing to select a default store.";
const stat = (file) => fs.lstatSync(file, { throwIfNoEntry: false });

const STORE_MARKER = ".gmax-protected-store";

function excluded(dir, records, marker) {
  const state = stat(records);
  if (state && !state.isDirectory()) throw new Error(REFUSAL);
  for (;;) {
    if (stat(path.join(dir, marker))) return true;
    if (state) {
      const key = createHash("sha256").update(dir).digest("hex");
      if (stat(path.join(records, key))) return true;
    }
    const parent = path.dirname(dir);
    if (dir === parent) return false;
    dir = parent;
  }
}

function ordinaryStore(file, home = os.homedir()) {
  try {
    if (!file || !path.isAbsolute(home)) return false;
    const records = path.join(home, ".gmax", "protected-stores");
    const absolute = path.resolve(file);
    let existing = absolute;
    while (!stat(existing)) {
      const parent = path.dirname(existing);
      if (parent === existing) return false;
      existing = parent;
    }
    const physical = path.resolve(fs.realpathSync(existing), path.relative(existing, absolute));
    const isFile = existing === absolute && !fs.statSync(existing).isDirectory();
    for (const root of new Set([absolute, physical])) {
      if (excluded(isFile ? path.dirname(root) : root, records, STORE_MARKER))
        return false;
    }
    return true;
  } catch {
    return false;
  }
}

function assertOrdinaryStore(file) {
  if (!ordinaryStore(file)) throw new Error(REFUSAL);
}

function readRoutes(file) {
  assertOrdinaryStore(file);
  try {
    const info = stat(file);
    if (!info) return [];
    if (!info.isFile() || info.size > 1024 * 1024) throw new Error();
    const fd = fs.openSync(file, "r");
    const data = Buffer.alloc(info.size + 1);
    try {
      if (fs.readSync(fd, data, 0, data.length, 0) !== info.size)
        throw new Error();
    } finally {
      fs.closeSync(fd);
    }
    const { stores } = JSON.parse(
      new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(data.subarray(0, info.size)),
    );
    if (!Array.isArray(stores)) throw new Error();
    const prefixes = new Set();
    return stores.map(({ prefix, home, mode = "standard" }) => {
      if (mode !== "standard" || !path.isAbsolute(prefix) || !path.isAbsolute(home) ||
          prefix.includes("\0") || home.includes("\0") || prefixes.has(path.resolve(prefix)))
        throw new Error();
      prefixes.add(path.resolve(prefix));
      return { prefix: path.resolve(prefix), home: path.resolve(home) };
    });
  } catch {
    throw new Error(ROUTE_ERROR);
  }
}

function isStoreRefusal(error) {
  return error?.message === REFUSAL || error?.message === ROUTE_ERROR;
}

module.exports = { excluded, REFUSAL, STORE_MARKER, ordinaryStore, assertOrdinaryStore, readRoutes, isStoreRefusal };
