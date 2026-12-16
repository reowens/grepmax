// Exercise input rejection before any comparison, model load or service startup.
const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { outputDirectory, pin, treeDigest } = require('../crates/gmaxd/check/cli/inputs.mjs');

function scratch(t) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'gmax-inputs-')));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

const drivers = {
  core: 'differ', read: 'read/read', admin: 'admin/differ', hooks: 'hooks/hooks',
  replay: 'mcp/replay', serve: 'serve/serve',
};
for (const [group, driver] of Object.entries(drivers)) {
  test(group + ' refuses a candidate checkout used as its own historical reference', t => {
    const dir = scratch(t);
    const out = path.join(dir, 'output');
    fs.mkdirSync(path.join(dir, 'payload'));
    const root = path.resolve(__dirname, '..');
    const result = spawnSync(process.execPath, [path.join(root, 'crates/gmaxd/check/cli', driver + '.mjs'),
      '--out', out, '--reference', root, '--payload', dir + '/payload', '--rust', process.execPath], {
      cwd: dir, timeout: 10000, encoding: 'utf8', env: { HOME: dir, PATH: '/usr/bin:/bin' },
    });
    assert.ifError(result.error);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Keep reference.*separate/);
    const report = JSON.parse(fs.readFileSync(path.join(out, 'inventory.json')));
    assert.equal(report.group, group);
    assert.equal(report.pin, pin);
    assert.equal(report.complete, false);
  });
}

test('a results directory cannot reuse, overwrite or alias an input', t => {
  const dir = scratch(t);
  const payload = path.join(dir, 'payload');
  const out = path.join(dir, 'results');
  fs.mkdirSync(payload);
  fs.symlinkSync(payload, path.join(dir, 'alias'));
  assert.throws(() => outputDirectory({ payload, out: path.join(dir, 'alias', 'work') }), /overlaps input/);
  outputDirectory({ payload, out });
  assert.throws(() => outputDirectory({ payload, out }), { code: 'EEXIST' });
  const before = treeDigest(payload);
  fs.writeFileSync(path.join(payload, 'file'), 'change');
  assert.notEqual(treeDigest(payload), before);
  fs.symlinkSync(out, path.join(payload, 'foreign'));
  assert.throws(() => treeDigest(payload), /link or special file/);
});
