#!/usr/bin/env node
/**
 * Postinstall intentionally does not modify user-home agent configuration.
 * Users can install or update integrations explicitly with:
 *
 *   gmax plugin add
 *   gmax plugin update
 */
const fs = require("node:fs");
const path = require("node:path");

const quiet = process.env.GMAX_POSTINSTALL_QUIET === "1";
const say = (line) => {
  if (!quiet) console.log(line);
};

say("gmax installed. To install or update editor plugins, run: gmax plugin update");

const root = path.resolve(__dirname, "..");
const launcher = path.join(root, "dist", "launcher.js");

/** Whether `file` is a script (`#!`), not a native binary linked in by an earlier run. */
function isScript(file) {
  const fd = fs.openSync(file, "r");
  try {
    const head = Buffer.alloc(2);
    return fs.readSync(fd, head, 0, 2, 0) === 2 && head.toString("latin1") === "#!";
  } finally {
    fs.closeSync(fd);
  }
}

/**
 * Replaces the launcher at npm's `bin` target with a hard link to the
 * verified binary, or a copy when the link fails (another filesystem), so a
 * call to `gmax` starts no Node. The new file is written beside the launcher
 * and renamed over it, so a failure leaves the launcher in place.
 */
function linkBinary(binary) {
  const tmp = path.join(path.dirname(launcher), `.launcher.${process.pid}`);
  try {
    try {
      fs.linkSync(binary, tmp);
    } catch {
      fs.copyFileSync(binary, tmp);
      fs.chmodSync(tmp, 0o755);
    }
    fs.renameSync(tmp, launcher);
    return null;
  } catch (err) {
    try {
      fs.rmSync(tmp, { force: true });
    } catch {}
    return err.message;
  }
}

// The launcher's native binary check (checksum and --version), then the link.
// npm 12 skips this script unless the user allows it, and the launcher then
// checks on its first call. It never fails the install; any failure keeps the
// launcher, which runs the binary at the cost of 1 Node start per call.
try {
  if (!isScript(launcher)) {
    // `npm rebuild`: an earlier run already linked the binary in.
    say("gmax: the native binary is already linked in.");
  } else {
    const result = require(launcher).resolveNative({ root });
    if (result.kind !== "native") {
      say(`gmax: ${result.reason}`);
    } else if (process.platform === "win32") {
      // npm's `gmax.cmd` shim runs `node dist/launcher.js`, so the launcher stays.
      say(`gmax: native binary for ${result.key} verified.`);
    } else if (!(process.env.npm_config_user_agent ?? "").startsWith("npm/")) {
      // Other package managers' bin shims may run `node <file>`, which a binary breaks.
      say(`gmax: native binary for ${result.key} verified; the launcher stays (not installed by npm).`);
    } else {
      const failed = linkBinary(result.binary);
      say(
        failed
          ? `gmax: native binary for ${result.key} verified; could not link it in (${failed}), so the launcher stays.`
          : `gmax: native binary for ${result.key} verified and linked in.`,
      );
    }
  }
} catch {}
