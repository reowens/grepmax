// The npm tarball fixes both the version and the archive digests. No remote
// manifest, platform probing downloads or fallback to another build.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const { Readable, Transform } = require("node:stream");
const { pipeline } = require("node:stream/promises");
const { hashFile, regularFile, verifyAssets, EXECUTABLE, MANIFEST } = require("./gmax-assets.cjs");

function platform(os = process.platform, arch = process.arch, report = () => process.report.getReport()) {
  if (os === "darwin" && arch === "arm64") return "darwin-arm64";
  if (os !== "linux" || !["x64", "arm64"].includes(arch)) throw Error(`Unsupported host: ${os}-${arch}`);
  const { header, sharedObjects } = report();
  if (header.glibcVersionRuntime) {
    const [major, minor] = header.glibcVersionRuntime.split(".").map(Number);
    if (!(major > 2 || major === 2 && minor >= 28)) throw Error("grepmax requires glibc 2.28 or later");
    return `linux-${arch}-gnu`;
  }
  // Musl Node builds can omit the loader from sharedObjects.
  if (sharedObjects?.some(p => /\/(ld-musl-|libc\.musl-)/.test(p)) ||
      fs.existsSync(arch === "x64" ? "/lib/ld-musl-x86_64.so.1" : "/lib/ld-musl-aarch64.so.1"))
    return `linux-${arch}-musl`;
  throw Error("Could not identify Linux libc. Expected glibc or musl.");
}

function archiveName(version, key) {
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version) ||
      !/^(darwin-arm64|linux-(x64|arm64)-(gnu|musl))$/.test(key))
    throw Error("Invalid grepmax version or platform");
  return `gmax-${version}-${key}.tar.gz`;
}

async function download(url, file, size, request) {
  const signal = AbortSignal.timeout(300_000);
  for (let hop = 0; hop <= 5; hop++) {
    const response = await request(url, { redirect: "manual", signal });
    if ([301, 302, 303, 307, 308].includes(response.status)) {
      await response.body?.cancel();
      const location = response.headers.get("location");
      if (!location) throw Error("Missing download redirect");
      const next = new URL(location, url);
      if (next.protocol !== "https:" || next.username || next.password) throw Error("Unsafe download redirect");
      url = next.href;
      continue;
    }
    if (response.status !== 200 || !response.body) {
      await response.body?.cancel();
      throw Error(`GitHub archive download failed (HTTP ${response.status})`);
    }
    let bytes = 0;
    await pipeline(Readable.fromWeb(response.body), new Transform({
      transform(chunk, encoding, done) {
        bytes += chunk.length;
        if (bytes > size) return done(Error("Oversized native archive"));
        done(null, chunk);
      },
    }), fs.createWriteStream(file, { flags: "wx", mode: 0o600 }));
    if (bytes !== size) throw Error("Incomplete native archive");
    return;
  }
  throw Error("Too many download redirects");
}

function verifyTree(dir, manifest, key) {
  if (!fs.lstatSync(dir).isDirectory()) throw Error("Expected native directory");
  const inventory = verifyAssets(dir, manifest, key);
  const expected = new Set([MANIFEST, ...inventory.files.map(f => f.path)]);
  for (const name of fs.readdirSync(dir, { recursive: true })) {
    const stat = fs.lstatSync(path.join(dir, name));
    if (!stat.isDirectory() && (!stat.isFile() || stat.nlink !== 1 || !expected.delete(name)))
      throw Error(`Unexpected native file: ${name}`);
  }
  if (expected.size) throw Error("Incomplete native installation");
  const exe = regularFile(dir, EXECUTABLE);
  const identity = execFileSync(exe, ["--installation-identity"], {
    env: { ...process.env, GMAX_PACKAGE_ROOT: dir }, encoding: "utf8", timeout: 30_000, maxBuffer: 4096,
  });
  if (identity.trim() !== `${manifest.version} ${manifest.binaries[key].assetsSha256}`)
    throw Error("Native version or inventory identity mismatch");
}

async function install(root, key = platform(), request = fetch) {
  const pkg = JSON.parse(fs.readFileSync(regularFile(root, "package.json")));
  const metadata = name => JSON.parse(fs.readFileSync(regularFile(root, "dist/vendor/gmaxd/" + name)));
  const manifest = metadata("manifest.json");
  const record = metadata("downloads.json")[key];
  const name = archiveName(pkg.version, key);
  if (pkg.name !== "grepmax" || manifest.version !== pkg.version || !manifest.binaries?.[key] ||
      record?.archive !== name || !/^[0-9a-f]{64}$/.test(record.sha256) ||
      !Number.isSafeInteger(record.size) || record.size < 1 || record.size > 4 * 1024 ** 3)
    throw Error(`Invalid download metadata for ${name}`);

  const target = path.join(root, "native");
  if (fs.lstatSync(target, { throwIfNoEntry: false })) return verifyTree(target, manifest, key);
  const tmp = fs.mkdtempSync(path.join(root, ".grepmax-"));
  try {
    const file = path.join(tmp, name);
    const dir = path.join(tmp, "payload");
    await download(`https://github.com/reowens/grepmax/releases/download/v${pkg.version}/${name}`, file, record.size, request);
    if (hashFile(file) !== record.sha256) throw Error(`Checksum mismatch for ${name}`);
    // Only extract the exact archive pinned in this npm package. The release
    // packer includes only inventory-listed regular files, with relative paths.
    fs.mkdirSync(dir, { mode: 0o755 });
    // Keep the installer's ownership even when uid 0 lacks permission to chown.
    execFileSync("tar", ["-xozf", file, "-C", dir], {
      env: { PATH: "/usr/bin:/bin", COPYFILE_DISABLE: "1" }, timeout: 120_000,
    });
    verifyTree(dir, manifest, key);
    try {
      fs.renameSync(dir, target);
    } catch (e) {
      if (!["ENOTEMPTY", "EEXIST"].includes(e.code)) throw e;
      // Simultaneous first launches can finish in either order.
      verifyTree(target, manifest, key);
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

module.exports = { archiveName, platform, install };
