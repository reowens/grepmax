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

test('the glibc floor suffix is the same target; any other triple is not', () => {
  assert.equal(targetKind('linux-x64-gnu', 'x86_64-unknown-linux-gnu.2.28'), 'exact');
  assert.equal(targetKind('linux-x64-musl', 'x86_64-unknown-linux-musl.2.28'), null);
  assert.equal(targetKind('darwin-arm64', 'x86_64-apple-darwin'), null);
});

test('a complete proof passes the release rules', () => {
  assert.deepEqual(proofProblems('linux-x64-gnu', proof('linux-x64-gnu', 'x86_64-unknown-linux-gnu.2.28'), { ...facts, release: true }), []);
});

test('packing needs the binary, the source and the version; a release also needs runs, harnesses, licenses and the exact target', () => {
  const unrun = proof('linux-arm64-gnu', 'aarch64-unknown-linux-gnu', { checks: { version: { printed: '1.2.3' } } });
  assert.deepEqual(proofProblems('linux-arm64-gnu', unrun, facts), []);
  assert.deepEqual(proofProblems('linux-arm64-gnu', unrun, { ...facts, release: true }), ['no add, index and search run on this platform']);
  assert.deepEqual(proofProblems('win32-x64-msvc', unrun, facts), ['unknown platform win32-x64-msvc']);
  const wrong = proof('linux-arm64-musl', 'aarch64-unknown-linux-musl', {
    binarySha256: 'c'.repeat(64), sourceSha256: 'd'.repeat(64), checks: { version: { printed: '1.2.2' } } });
  assert.deepEqual(proofProblems('linux-arm64-musl', wrong, facts), [
    'the proof names another binary', 'the proof is for other source', '--version printed "1.2.2", not 1.2.3']);
  const partial = proof('darwin-arm64', 'aarch64-apple-darwin', {
    notices: { crates: 2, withoutLicenseFile: ['x@1 (MIT)'] },
    checks: { version: { printed: '1.2.3' }, smoke: { pass: true }, harnesses: { core: { cases: 2, equal: 2 }, replay: { cases: 4, equal: 3 } } } });
  assert.deepEqual(proofProblems('darwin-arm64', partial, { ...facts, release: true }), [
    '1 crates have no license text in the notices (x@1 (MIT))']);
  assert.deepEqual(proofProblems('linux-x64-gnu', proof('darwin-arm64', 'aarch64-apple-darwin'), facts),
    ['the proof is not a schemaVersion 1 proof for this platform']);
});

test('the harnesses run on the P3 platform only, and a case differing only on stderr passes', () => {
  const release = { ...facts, release: true };
  const harnesses = (overrides) => ({ ...Object.fromEntries(HARNESSES.map(name => [name, { cases: 2, equal: 2 }])), ...overrides });
  const p3 = (h) => proof('linux-x64-gnu', 'x86_64-unknown-linux-gnu', { checks: { version: { printed: '1.2.3' }, smoke: { pass: true }, harnesses: h } });
  assert.deepEqual(proofProblems('linux-x64-gnu', p3(harnesses({ admin: { cases: 10, equal: 2, stderrOnly: 8 } })), release), []);
  assert.deepEqual(proofProblems('linux-x64-gnu', p3(harnesses({ read: { cases: 4, equal: 2, stderrOnly: 1 } })), release),
    ['harness read: 2 of 4 equal, 1 differing on stderr only']);
  assert.deepEqual(proofProblems('linux-x64-gnu', p3({}), release), ['no harness results for core, read, admin, replay, serve, hooks']);
  const mac = proof('darwin-arm64', 'aarch64-apple-darwin', { checks: { version: { printed: '1.2.3' }, smoke: { pass: true } } });
  assert.deepEqual(proofProblems('darwin-arm64', mac, release), []);
});
