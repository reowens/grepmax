const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { execFileSync, spawnSync } = require('node:child_process');
const { platform, archiveName, install } = require('./native-download.cjs');
const { hashFile, comparePaths } = require('./gmax-assets.cjs');

const version = '1.2.3';
const targets = Object.keys(require('./gmaxd-acceptance.cjs').PLATFORMS);

function fixture(t, key) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'grepmax download '));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const root = path.join(tmp, 'node_modules/grepmax');
  function write(file, value, mode = 0o644) {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, value, { mode });
  }
  const payload = path.join(tmp, 'payload');
  const files = [];
  const add = (name, body = name, executable = false) => {
    const file = path.join(payload, name);
    write(file, body, executable ? 0o755 : 0o644);
    files.push({ path: name, sha256: hashFile(file), executable, size: fs.statSync(file).size });
  };
  add('bin/gmaxd', `#!/bin/sh
if [ "$1" = --installation-identity ]; then
  printf '${version} %s\\n' "$("${process.execPath}" -e "process.stdout.write(require('node:crypto').hash('sha256',require('node:fs').readFileSync(process.argv[1])))" "$GMAX_PACKAGE_ROOT/gmax-assets.json")"
else
  printf '%s\\n' "$@"
fi
`, true);
  const binary = files[0];
  for (const name of ['LICENSE', 'notices/NOTICE', 'plugins/grepmax/hooks.json',
    '.claude-plugin/marketplace.json', 'grammars/tree-sitter-swift.wasm']) add(name);
  const assets = { grammars: 'grammars', plugins: 'plugins', marketplace: '.claude-plugin', notices: 'notices' };
  if (key === 'darwin-arm64') {
    assets.mlx = 'mlx-embed-server';
    add('mlx-embed-server/server.py');
  }
  let onnx = { kind: 'system', soname: 'libonnxruntime.so.1', minimumVersion: '1.30' };
  if (!key.endsWith('musl')) {
    onnx = { kind: 'bundled', version: '1.30', path: key === 'darwin-arm64' ? 'lib/libonnxruntime.1.dylib' : 'lib/libonnxruntime.so.1' };
    add(onnx.path);
    for (const name of ['pins.json', 'LICENSE', 'ThirdPartyNotices.txt']) add('notices/onnxruntime/' + name);
  }
  const sourceSha256 = 'c'.repeat(64);
  const identity = { schemaVersion: 1, version, sourceSha256 };
  const inventory = path.join(payload, 'gmax-assets.json');
  write(inventory, JSON.stringify({ ...identity, platform: key, target: key, executable: binary.path,
    onnx, assets, maintenance: { kind: 'unavailable', reason: 'fixture' }, files: files.sort(comparePaths) }));
  const entry = { file: binary.path, target: key, sha256: binary.sha256, size: binary.size, assetsSha256: hashFile(inventory) };
  const archive = archiveName(version, key);
  const file = path.join(tmp, archive);
  execFileSync('tar', ['-czf', file, 'gmax-assets.json', ...files.map(f => f.path)], { cwd: payload });
  const bytes = fs.readFileSync(file);
  const metadata = path.join(root, 'dist/vendor/gmaxd');
  write(path.join(metadata, 'manifest.json'), JSON.stringify({ ...identity, binaries: { [key]: entry } }));
  write(path.join(metadata, 'downloads.json'), JSON.stringify({ [key]: { archive, size: bytes.length, sha256: hashFile(file) } }));
  write(path.join(root, 'package.json'), JSON.stringify({ name: 'grepmax', version }));
  for (const name of ['gmax-assets.cjs', 'postinstall.js', 'native-download.cjs'])
    write(path.join(root, 'scripts', name), fs.readFileSync(path.join(__dirname, name)));
  write(path.join(root, 'dist/gmax'), fs.readFileSync(path.join(__dirname, 'gmax')), 0o755);
  const bin = path.join(tmp, 'node_modules/.bin');
  fs.mkdirSync(bin);
  for (const name of ['grepmax', 'gmax']) fs.symlinkSync('../grepmax/dist/gmax', path.join(bin, name));
  return { root, file, bytes, bin, url: `https://github.com/reowens/grepmax/releases/download/v${version}/${archive}` };
}

test('one wrapper and one npm publish operation', () => {
  const pkg = require('../package.json');
  assert.equal(pkg.name, 'grepmax');
  assert.equal(pkg.optionalDependencies, undefined);
  assert.deepEqual(pkg.files.filter(name => name.startsWith('dist/')).sort(),
    ['dist/gmax', 'dist/vendor/gmaxd/downloads.json', 'dist/vendor/gmaxd/manifest.json']);
  const workflow = fs.readFileSync(path.join(__dirname, '../.github/workflows/release.yml'), 'utf8');
  assert.equal(workflow.match(/'npm', 'publish'/g)?.length, 1);
  assert.ok(workflow.indexOf("'--draft=false'") < workflow.indexOf("'npm', 'publish'"));
  assert.doesNotMatch(workflow, /grepmax-\*|receipt\['platforms'\]/);
});

for (const key of targets) test('fetches only ' + key + ' and reuses the verified tree', async t => {
  const [system, arch, libc] = key.split('-');
  const selected = platform(system, arch, () => libc === 'gnu'
    ? { header: { glibcVersionRuntime: '2.28' } } : { header: {}, sharedObjects: ['/lib/ld-musl-x86_64.so.1'] });
  assert.equal(selected, key);
  const { root, bytes, url } = fixture(t, key);
  const calls = [];
  const request = async input => {
    calls.push(input);
    return input === url ? Response.redirect('https://objects.example/archive?token=fixture', 302) : new Response(bytes);
  };
  await install(root, selected, request);
  await install(root, selected, request);
  assert.deepEqual(calls, [url, 'https://objects.example/archive?token=fixture']);
  fs.appendFileSync(path.join(root, 'native/bin/gmaxd'), 'corrupt');
  await assert.rejects(install(root, selected, request), /Native asset mismatch/);
});

test('download errors leave no usable or partial native tree', async t => {
  const key = 'linux-x64-gnu';
  const { root, bytes } = fixture(t, key);
  for (const [response, error] of [
    [Response.redirect('http://objects.example/archive'), /Unsafe/],
    [new Response(null, { status: 404 }), /HTTP 404/],
    [new Response(bytes.subarray(1)), /Incomplete/],
    [new Response(Buffer.alloc(bytes.length + 1)), /Oversized/],
    [new Response(Buffer.alloc(bytes.length)), /Checksum/],
  ]) {
    await assert.rejects(install(root, key, async () => response), error);
    assert.deepEqual(fs.readdirSync(root).sort(), ['dist', 'package.json', 'scripts']);
  }
  assert.throws(() => platform('win32', 'x64'), /Unsupported/);
  assert.throws(() => platform('linux', 'x64', () => ({ header: { glibcVersionRuntime: '2.27' } })), /2.28/);
});

for (const deferred of [false, true]) test('one download with setup ' + (deferred ? 'on first use' : 'run first'), t => {
  const { root, bin, file, url } = fixture(t, platform());
  const preload = path.join(root, 'mock.cjs');
  fs.writeFileSync(preload, `
    const fs = require('node:fs');
    global.fetch = async url => {
      if (url !== ${JSON.stringify(url)}) throw Error('wrong URL');
      fs.writeFileSync(__dirname + '/downloaded', url, { flag: 'wx' });
      return new Response(fs.readFileSync(${JSON.stringify(file)}));
    };
  `);
  const env = { ...process.env, NODE_OPTIONS: '--require="' + preload + '"' };
  delete env.GMAX_PACKAGE_ROOT;
  if (!deferred) execFileSync(process.execPath, [path.join(root, 'scripts/postinstall.js')], { env });
  const args = ['search', 'two words', '--agent'];
  for (const name of ['gmax', 'grepmax']) {
    const result = spawnSync(path.join(bin, name), args, { encoding: 'utf8', env });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, ['gmax', ...args, ''].join('\n'));
    env.PATH = '';
  }
  assert.equal(fs.readFileSync(path.join(root, 'downloaded'), 'utf8'), url);
});

test('npm packs a portable wrapper and installs it without network or optional packages', t => {
  const { root, file, url } = fixture(t, platform());
  const tmp = path.dirname(path.dirname(root));
  const consumer = path.join(tmp, 'consumer');
  fs.mkdirSync(consumer);
  fs.writeFileSync(path.join(consumer, 'package.json'), '{"name":"isolated-consumer","private":true}');
  const { bin, files, scripts } = require('../package.json');
  assert.equal(scripts.postinstall, undefined, 'npm must not run an install script for grepmax');
  fs.writeFileSync(path.join(root, 'package.json'), JSON.stringify({ name: 'grepmax', version, bin, files }));
  const env = { PATH: process.env.PATH, HOME: tmp, npm_config_cache: path.join(tmp, 'cache'), npm_config_offline: 'true' };
  const npm = (cwd, args) => execFileSync('npm', [...args, '--ignore-scripts'], { cwd, env, timeout: 30_000 });
  npm(root, ['pack', '--pack-destination', tmp]);
  npm(consumer, ['install', '--no-audit', '--no-fund', path.join(tmp, 'grepmax-' + version + '.tgz')]);
  const modules = path.join(consumer, 'node_modules');
  assert.deepEqual(fs.readdirSync(modules).filter(name => !name.startsWith('.')), ['grepmax']);
  assert.equal(fs.existsSync(path.join(modules, 'grepmax/native')), false);
  const preload = path.join(tmp, 'offline.cjs');
  fs.writeFileSync(preload, `
    global.fetch = async input => {
      if (input !== ${JSON.stringify(url)}) throw Error('wrong URL');
      return new Response(require('node:fs').readFileSync(${JSON.stringify(file)}));
    };
  `);
  env.NODE_OPTIONS = '--require="' + preload + '"';
  const invoke = name => execFileSync(path.join(modules, '.bin', name), ['--version'], { env, encoding: 'utf8' });
  assert.equal(invoke('grepmax'), 'gmax\n--version\n');
  env.PATH = '';
  assert.equal(invoke('gmax'), 'gmax\n--version\n');
});
