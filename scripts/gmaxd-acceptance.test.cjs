const test = require('node:test');
const assert = require('node:assert/strict');
const { HARNESSES, targetKind, proofProblems } = require('./gmaxd-acceptance.cjs');

const SHA = 'a'.repeat(64), SOURCE = 'b'.repeat(64);
const facts = { version: '1.2.3', sourceSha256: SOURCE, binarySha256: SHA };
function proof(key, target, overrides = {}) {
  return { schemaVersion: 1, platform: key, target, buildProfile: 'release', binarySha256: SHA, sourceSha256: SOURCE,
    notices: { crates: 1, withoutLicenseFile: [] },
    checks: { version: { printed: '1.2.3' }, smoke: { pass: true },
      harnesses: Object.fromEntries(HARNESSES.map(name => [name, { cases: 2, equal: 2 }])) }, ...overrides };
}

test('the glibc floor suffix is the same target; a Windows gnu build only stands in', () => {
  assert.equal(targetKind('linux-x64-gnu', 'x86_64-unknown-linux-gnu.2.28'), 'exact');
  assert.equal(targetKind('linux-x64-musl', 'x86_64-unknown-linux-musl.2.28'), null);
  assert.equal(targetKind('win32-x64-msvc', 'x86_64-pc-windows-gnu'), 'stand-in');
  assert.equal(targetKind('win32-arm64-msvc', 'aarch64-pc-windows-gnullvm'), 'stand-in');
  assert.equal(targetKind('win32-arm64-msvc', 'aarch64-pc-windows-msvc'), 'exact');
  assert.equal(targetKind('darwin-arm64', 'x86_64-apple-darwin'), null);
});

test('a complete proof passes the release rules', () => {
  assert.deepEqual(proofProblems('linux-x64-gnu', proof('linux-x64-gnu', 'x86_64-unknown-linux-gnu.2.28'), { ...facts, release: true }), []);
});

test('packing needs the binary, the source and the version; a release also needs runs, harnesses, licenses and the exact target', () => {
  const standIn = proof('win32-x64-msvc', 'x86_64-pc-windows-gnu', { checks: { version: { printed: '1.2.3' } } });
  assert.deepEqual(proofProblems('win32-x64-msvc', standIn, facts), []);
  assert.deepEqual(proofProblems('win32-x64-msvc', standIn, { ...facts, release: true }), [
    'x86_64-pc-windows-gnu is a stand-in; the package needs x86_64-pc-windows-msvc',
    'no add, index and search run on this platform',
    'no harness results for core, read, admin, replay, serve, hooks',
  ]);
  const unrun = proof('win32-arm64-msvc', 'aarch64-pc-windows-gnullvm', { checks: { version: { embedded: '1.2.3' } } });
  assert.deepEqual(proofProblems('win32-arm64-msvc', unrun, facts), []);
  assert.ok(proofProblems('win32-arm64-msvc', unrun, { ...facts, release: true }).includes('--version printed null, not 1.2.3'));
  const wrong = proof('linux-arm64-musl', 'aarch64-unknown-linux-musl', {
    binarySha256: 'c'.repeat(64), sourceSha256: 'd'.repeat(64), checks: { version: { printed: '1.2.2' } } });
  assert.deepEqual(proofProblems('linux-arm64-musl', wrong, facts), [
    'the proof names another binary', 'the proof is for other source', '--version printed "1.2.2", not 1.2.3']);
  const partial = proof('darwin-arm64', 'aarch64-apple-darwin', {
    notices: { crates: 2, withoutLicenseFile: ['x@1 (MIT)'] },
    checks: { version: { printed: '1.2.3' }, smoke: { pass: true }, harnesses: { core: { cases: 2, equal: 2 }, replay: { cases: 4, equal: 3 } } } });
  assert.deepEqual(proofProblems('darwin-arm64', partial, { ...facts, release: true }), [
    '1 crates have no license text in the notices (x@1 (MIT))', 'no harness results for read, admin, serve, hooks', 'harness replay: 3 of 4 equal']);
  assert.deepEqual(proofProblems('linux-x64-gnu', proof('darwin-arm64', 'aarch64-apple-darwin'), facts),
    ['the proof is not a schemaVersion 1 proof for this platform']);
});
