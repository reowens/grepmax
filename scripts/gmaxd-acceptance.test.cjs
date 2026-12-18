const test = require('node:test');
const assert = require('node:assert/strict');
const { targetKind } = require('./gmaxd-acceptance.cjs');

test('the glibc floor suffix is the same target; any other triple is not', () => {
  assert.equal(targetKind('linux-x64-gnu', 'x86_64-unknown-linux-gnu.2.28'), 'exact');
  assert.equal(targetKind('linux-x64-musl', 'x86_64-unknown-linux-musl.2.28'), null);
  assert.equal(targetKind('darwin-arm64', 'x86_64-apple-darwin'), null);
});
