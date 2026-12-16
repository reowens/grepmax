const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { gmaxdSourceDigest } = require('./bounded-source-digest.cjs');
const { PLATFORMS, HARNESSES } = require('./gmaxd-acceptance.cjs');

const VERSION = '1.2.3';

// A binary of the right executable format for each platform, distinct per key.
function binary(key) {
  const head = Buffer.alloc(64);
  const { os: system, cpu } = PLATFORMS[key];
  if (system === 'linux') { head.writeUInt32BE(0x7f454c46, 0); head.writeUInt16LE(cpu === 'x64' ? 0x3e : 0xb7, 18); }
  else if (system === 'darwin') { head.writeUInt32LE(0xfeedfacf, 0); head.writeUInt32LE(0x0100000c, 4); }
  else head.write('MZ', 0, 'latin1');
  return Buffer.concat([head, Buffer.from(key)]);
}

// A main package with the gmaxd source inputs, the scripts, and 1 complete result per platform.
function fixture(t) {
  const base = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'grepmax-assemble-')));
  t.after(() => fs.rmSync(base, { recursive: true, force: true }));
  const root = path.join(base, 'repo'), results = path.join(base, 'results');
  const write = (file, text) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, text); };
  write(path.join(root, 'package.json'), JSON.stringify({ name: 'grepmax', version: VERSION, license: 'Apache-2.0', devDependencies: { 'onnxruntime-node': '1.30.0' } }));
  for (const file of ['LICENSE', 'NOTICE', 'grammars/LICENSE-tree-sitter-swift', '.claude-plugin/marketplace.json',
    'plugins/grepmax/.claude-plugin/plugin.json', 'plugins/grepmax/hooks.json', 'plugins/grepmax/agents/semantic-explore.md',
    'plugins/grepmax/skills/grepmax/SKILL.md', 'licenses/onnxruntime/LICENSE', 'licenses/onnxruntime/ThirdPartyNotices.txt',
    ...['add', 'doctor', 'reindex', 'status'].map(name => `plugins/grepmax/commands/gmax-${name}.md`),
    ...['gemma/pyproject.toml', 'gemma/uv.lock', 'gemma_backend.py', 'prepare_gemma.py', 'pyproject.toml', 'server.py', 'uv.lock']
      .map(name => `mlx-embed-server/${name}`)]) write(path.join(root, file), file);
  const ort = path.join(root, 'node_modules/onnxruntime-node');
  write(path.join(ort, 'package.json'), JSON.stringify({ name: 'onnxruntime-node', version: '1.30.0' }));
  const sha256 = {};
  for (const [key, spec] of Object.entries(PLATFORMS)) {
    if (spec.libc === 'musl') continue;
    const lib = spec.os === 'darwin' ? 'libonnxruntime.1.dylib' : 'libonnxruntime.so.1';
    write(path.join(ort, 'bin/napi-v6', spec.os, spec.cpu, lib), key);
    sha256[key] = crypto.createHash('sha256').update(key).digest('hex');
  }
  write(path.join(root, 'licenses/onnxruntime/pins.json'), JSON.stringify({ version: '1.30.0', sha256 }));
  for (const file of ['crates/gmaxd/Cargo.toml', 'crates/gmaxd/Cargo.lock', 'crates/gmaxd/.cargo/config.toml', 'crates/gmaxd/src/main.rs',
    'crates/gmaxd/lmdb-js/build.rs', 'crates/gmaxd/grammars/kotlin/build.rs', 'mlx-embed-server/gemma-contract.json', 'grammars/tree-sitter-swift.wasm']) {
    write(path.join(root, file), file);
  }
  for (const name of ['bounded-source-digest.cjs', 'gmax', 'native-download.cjs', 'prepare-npm-entry.cjs', 'gmax-assets.cjs', 'gmaxd-acceptance.cjs', 'prepare-gmaxd-manifest.cjs', 'pack-platforms.mjs', 'assemble-gmaxd.mjs']) {
    write(path.join(root, 'scripts', name), fs.readFileSync(path.join(__dirname, name)));
  }
  const sourceSha256 = gmaxdSourceDigest(root);
  for (const [key, spec] of Object.entries(PLATFORMS)) {
    const bytes = binary(key);
    write(path.join(results, key, spec.file), bytes);
    write(path.join(results, key, 'THIRD-PARTY-NOTICES.txt'), `notices for ${key}`);
    write(path.join(results, key, 'acceptance.json'), JSON.stringify({ schemaVersion: 1, platform: key, target: spec.target,
      buildProfile: 'release', binarySha256: crypto.createHash('sha256').update(bytes).digest('hex'), sourceSha256,
      notices: { crates: 1, withoutLicenseFile: [] },
      checks: { version: { printed: VERSION }, smoke: { pass: true }, harnesses: Object.fromEntries(HARNESSES.map(name => [name, { cases: 3, equal: 3 }])) } }));
  }
  return { root, results, out: path.join(base, 'npm'), sourceSha256 };
}

const prepare = (root, manifest) => spawnSync('node', [path.join(root, 'scripts/prepare-gmaxd-manifest.cjs'), manifest, '--required'], { encoding: 'utf8' });

test('complete results assemble under the release rules and pass the release prepare', async t => {
  const { root, results, out, sourceSha256 } = fixture(t);
  const { assemble } = await import(path.join(root, 'scripts/assemble-gmaxd.mjs'));
  const { manifest, acceptance } = assemble({ root, results, out, release: true });
  assert.equal(manifest.sourceSha256, sourceSha256);
  assert.deepEqual(Object.keys(manifest.binaries).sort(), Object.keys(PLATFORMS).sort());
  assert.equal(acceptance.release, true);
  for (const key of Object.keys(PLATFORMS)) {
    assert.equal(fs.existsSync(path.join(out, key, 'package.json')), false);
    assert.equal(manifest.binaries[key].package, undefined);
    require('./gmax-assets.cjs').verifyAssets(path.join(out, key), manifest, key);
  }
  const draft = path.join(root, 'draft');
  fs.mkdirSync(draft);
  const release = require('./release-draft.cjs');
  const platforms = release.packPlatforms({ gmaxdDir: out, version: VERSION, outDir: draft });
  const receipt = JSON.parse(release.receiptText({ version: VERSION, platforms }));
  assert.deepEqual(Object.keys(receipt.downloads).sort(), Object.keys(PLATFORMS).sort());
  for (const key of Object.keys(PLATFORMS)) {
    const record = receipt.downloads[key];
    assert.equal(record.archive, `gmax-${VERSION}-${key}.tar.gz`);
    const file = path.join(draft, record.archive);
    assert.equal(fs.statSync(file).size, record.size);
    assert.equal(require('./gmax-assets.cjs').hashFile(file), record.sha256);
    const files = spawnSync('tar', ['-tzf', file], { encoding: 'utf8' });
    assert.equal(files.status, 0, files.stderr);
    assert.match(files.stdout, /^bin\/gmaxd$/m);
    assert.doesNotMatch(files.stdout, /package\.json/);
  }
  assert.equal(fs.readFileSync(path.join(out, 'darwin-arm64', 'THIRD-PARTY-NOTICES.txt'), 'utf8'), 'notices for darwin-arm64');
  const result = prepare(root, path.join(out, 'manifest.json'));
  assert.equal(result.status, 0, result.stderr);
  const { prepare: prepareEntry } = require(path.join(root, 'scripts/prepare-npm-entry.cjs'));
  const dist = path.join(root, 'dist');
  prepareEntry(dist, receipt.downloads);
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dist, 'vendor/gmaxd/downloads.json'))), receipt.downloads);
  assert.throws(() => prepareEntry(dist, {}), /complete download table/);
  for (const name of ['manifest.json', 'acceptance.json']) {
    assert.equal(fs.readFileSync(path.join(root, 'dist/vendor/gmaxd', name), 'utf8'), fs.readFileSync(path.join(out, name), 'utf8'));
  }
});

test('the release prepare refuses a manifest from other source and a proof short of the release rules', async t => {
  const { root, results, out } = fixture(t);
  const { assemble } = await import(path.join(root, 'scripts/assemble-gmaxd.mjs'));
  const proofFile = path.join(results, 'darwin-arm64', 'acceptance.json');
  const proof = JSON.parse(fs.readFileSync(proofFile, 'utf8'));
  fs.writeFileSync(proofFile, JSON.stringify({ ...proof, checks: { version: { printed: VERSION } } }));
  assert.throws(() => assemble({ root, results, out, release: true }), /darwin-arm64: no add, index and search run on this platform/);
  assemble({ root, results, out });
  assert.match(prepare(root, path.join(out, 'manifest.json')).stderr, /the release rules refuse .*\n {2}darwin-arm64: no add, index and search run/);
  fs.appendFileSync(path.join(root, 'crates/gmaxd/src/main.rs'), '// edited');
  assert.match(prepare(root, path.join(out, 'manifest.json')).stderr, /was built from source [0-9a-f]{64}, not this tree's/);
  const plain = spawnSync('node', [path.join(root, 'scripts/prepare-gmaxd-manifest.cjs'), path.join(out, 'manifest.json')], { encoding: 'utf8' });
  assert.equal(plain.status, 0);
  assert.match(plain.stderr, /the build carries no manifest/);
  assert.equal(fs.existsSync(path.join(root, 'dist/vendor/gmaxd/manifest.json')), false);
});
