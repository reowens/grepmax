// Exercise the public shell entry with generated release receipts. No network,
// real installation, Node runtime in the payload, or model is needed.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const { join } = require('node:path');
const { createHash } = require('node:crypto');
const { spawnSync, execFileSync } = require('node:child_process');
const { receiptText } = require('./release-draft.cjs');
const { archiveName, platform } = require('./native-download.cjs');

const installer = fs.readFileSync(join(__dirname, 'install.sh'));
const sha = data => createHash('sha256').update(data).digest('hex');
const releases = 'https://github.com/reowens/grepmax/releases/';
const receipt = 'release-SOURCE-ARTIFACT.json';
const aliases = ['gmax', 'grepmax'];

function fixture(t) {
  const dir = fs.realpathSync(fs.mkdtempSync(join(os.tmpdir(), 'gmax-direct-')));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const prefix = join(dir, 'install prefix');
  const key = platform();
  const log = join(dir, 'requests');
  fs.writeFileSync(log, '');
  fs.writeFileSync(join(dir, 'curl'), [
    '#!/bin/sh',
    'set -eu',
    'case " $* " in *" --proto =https --proto-redir =https "*) ;; *) exit 2 ;; esac',
    'for url in "$@"; do :; done',
    'echo "$url" >> "$HOME/requests"',
    'cat "$HOME/$(basename "$url")"',
  ].join('\n'), { mode: 0o755 });

  function release(version, fault) {
    const payload = join(dir, version);
    fs.mkdirSync(join(payload, 'bin'), { recursive: true });
    const executable = 'bin/gmaxd';
    const script = [
      '#!/bin/sh',
      'set -eu',
      'case "$0:$1" in',
      '  */gmaxd:--installation-identity)',
      '    cd "$(dirname "$0")/.."',
      '    if command -v sha256sum >/dev/null; then hash=$(sha256sum gmax-assets.json)',
      '    else hash=$(shasum -a 256 gmax-assets.json); fi',
      '    echo "' + version + ' $(echo "$hash" | cut -d" " -f1)" ;;',
      '  */gmax:--version|*/grepmax:--version) echo "' + (fault === 'probe' ? '0.0.0' : version) + '" ;;',
      '  *) exit 3 ;;',
      'esac',
    ].join('\n');
    fs.writeFileSync(join(payload, executable), script, { mode: 0o755 });
    const inventory = { schemaVersion: 1, version, platform: key, executable, files: [
      { path: executable, size: script.length, executable: true, sha256: sha(fault === 'asset' ? '' : script) },
    ] };
    fs.writeFileSync(join(payload, 'gmax-assets.json'), JSON.stringify(inventory));
    const names = ['gmax-assets.json', executable];
    if (fault === 'link') {
      fs.symlinkSync('../outside', join(payload, 'unsafe'));
      names.push('unsafe');
    }
    const archive = archiveName(version, key);
    const file = join(dir, archive);
    execFileSync('tar', ['-czf', file, '--', ...names], { cwd: payload, env: { PATH: '/usr/bin:/bin', COPYFILE_DISABLE: '1' } });
    const bytes = fs.readFileSync(file);
    const platforms = [{ key, archive, size: bytes.length, sha256: sha(fault === 'archive' ? '' : bytes) }];
    fs.writeFileSync(join(dir, receipt), receiptText({
      version, commit: '1'.repeat(40), archive: 'grepmax-' + version + '.tgz', sha256: sha('npm'), platforms,
    }));
    return releases + 'download/v' + version + '/' + archive;
  }

  function run(args, failure) {
    const result = spawnSync('/bin/sh', ['-s', '--', '--prefix', prefix, ...args], {
      cwd: dir, env: { HOME: dir, PATH: dir + ':' + process.env.PATH },
      input: installer, encoding: 'utf8', timeout: 30000,
    });
    if (result.error) throw result.error;
    assert.equal(result.signal, null);
    if (failure) {
      assert.notEqual(result.status, 0);
      assert.match(result.stderr, failure);
    } else assert.equal(result.status, 0, result.stderr);
    const calls = fs.readFileSync(log, 'utf8').split('\n').filter(Boolean);
    fs.writeFileSync(log, '');
    return calls;
  }

  function check(version) {
    for (const name of aliases) {
      const alias = join(prefix, 'bin', name);
      assert.equal(fs.readlinkSync(alias), '../lib/gmax/current/bin/gmaxd');
      assert.equal(execFileSync(alias, ['--version'], { env: { PATH: '' }, encoding: 'utf8' }).trim(), version);
    }
  }
  return { prefix, release, run, check };
}

test('latest and pinned versions each request one host archive, then both aliases roll back offline', t => {
  const { prefix, release, run, check } = fixture(t);
  const first = release('1.0.0');
  assert.deepEqual(run([]), [releases + 'latest/download/' + receipt, first]);
  check('1.0.0');
  const oldExe = fs.realpathSync(join(prefix, 'bin/gmax'));
  const second = release('1.0.1');
  assert.deepEqual(run(['--version', '1.0.1']), [releases + 'download/v1.0.1/' + receipt, second]);
  check('1.0.1');
  assert.deepEqual(run(['--rollback']), []);
  check('1.0.0');
  assert.deepEqual(run(['--rollback']), []);
  check('1.0.1');
  fs.appendFileSync(oldExe, '\n');
  assert.deepEqual(run(['--rollback'], /asset mismatch/), []);
  check('1.0.1');
});

test('reject release corruption, unsafe members, wrong metadata and failed readiness before switching', t => {
  const { prefix, release, run, check } = fixture(t);
  release('2.0.0');
  run([]);
  const current = join(prefix, 'lib/gmax/current');
  const target = fs.readlinkSync(current);
  assert.deepEqual(run(['--version', '2.0.1'], /wrong release version/), [releases + 'download/v2.0.1/' + receipt]);
  for (const [fault, expected] of [
    ['archive', /checksum mismatch/], ['asset', /asset mismatch/],
    ['link', /unsafe archive member/], ['probe', /unexpected --version/],
  ]) {
    release('2.0.1', fault);
    run([], expected);
    assert.equal(fs.readlinkSync(current), target);
    check('2.0.0');
  }
});

test('refuse unmanaged aliases, including broken npm links, without downloading', t => {
  const { prefix, run } = fixture(t);
  const alias = join(prefix, 'bin/grepmax');
  fs.mkdirSync(join(prefix, 'bin'), { recursive: true });
  fs.symlinkSync('../lib/node_modules/grepmax/bin.js', alias);
  assert.deepEqual(run([], /refusing to replace/), []);
  assert.equal(fs.readlinkSync(alias), '../lib/node_modules/grepmax/bin.js');
  assert.equal(fs.readdirSync(join(prefix, 'bin')).length, 1);
});

test('resume initial activation after interruption without replacing either alias', t => {
  const { prefix, release, run, check } = fixture(t);
  fs.mkdirSync(join(prefix, 'bin'), { recursive: true });
  const alias = join(prefix, 'bin/gmax');
  fs.symlinkSync('../lib/gmax/current/bin/gmaxd', alias);
  const before = fs.lstatSync(alias).ino;
  release('3.0.0');
  run([]);
  check('3.0.0');
  assert.equal(fs.lstatSync(alias).ino, before);
});
