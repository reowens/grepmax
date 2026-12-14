#!/usr/bin/env node
/**
 * Postinstall intentionally does not modify user-home agent configuration.
 * Users can install or update integrations explicitly with:
 *
 *   gmax plugin add
 *   gmax plugin update
 */
if (process.env.GMAX_POSTINSTALL_QUIET !== "1") {
  console.log(
    "gmax installed. To install or update editor plugins, run: gmax plugin update",
  );
}

// The launcher's native binary check (checksum and --version), run once here
// so the first `gmax` call need not; npm 12 skips this script unless the user
// allows it, and the launcher then checks on its first call. It never fails
// the install; any failure leaves `gmax` on Node's CLI.
try {
  const result = require("../dist/launcher.js").resolveNative({ root: require("node:path").resolve(__dirname, "..") });
  if (process.env.GMAX_POSTINSTALL_QUIET !== "1") {
    console.log(result.kind === "native" ? `gmax: native binary for ${result.key} verified.` : `gmax: ${result.reason}; gmax runs the Node CLI.`);
  }
} catch {}
