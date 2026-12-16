const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { hashFile } = require('./gmax-assets.cjs');
const { GMAXD_PLATFORMS } = require('./release-draft.cjs');
const { stage } = require('./release-stage.cjs');

const workflow = '.github/workflows/release.yml';
const yaml = fs.readFileSync(workflow, 'utf8');
const { version } = require('../package.json');
const tag = 'v' + version;
const commit = 'a'.repeat(40);

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'gmax-stage-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const dir = path.join(root, 'local-releases', tag, 'draft');
  fs.mkdirSync(dir, { recursive: true });
  function write(name, contents) {
    const file = path.join(dir, name);
    fs.writeFileSync(file, contents);
    return { archive: name, sha256: hashFile(file), size: fs.statSync(file).size };
  }
  const downloads = Object.fromEntries(GMAXD_PLATFORMS.map(key => [key, write(`gmax-${version}-${key}.tar.gz`, key)]));
  const pkg = write(`grepmax-${version}.tgz`, 'wrapper');
  write('release-SOURCE-ARTIFACT.json', JSON.stringify({ gitTag: tag, sourceCommit: commit, version, ...pkg, downloads }));
  const assets = fs.readdirSync(dir).map(name => ({ name, digest: 'sha256:' + hashFile(path.join(dir, name)) }));
  const fx = { assets, dir, tagged: true, yaml, release: { isDraft: true, assets: structuredClone(assets) }, runs: [], writes: [] };
  function exec(cmd, args) {
    const ok = (stdout = '') => ({ status: 0, stdout });
    if (cmd === 'git') {
      if (args[0] === 'rev-parse') return ok(args.includes('--absolute-git-dir') ? root : commit);
      if (args[0] === 'ls-remote') return ok(commit + '\trefs/heads/main\n' + (fx.tagged ? commit + '\trefs/tags/' + tag : ''));
      if (args[0] === 'ls-tree') return ok(workflow);
      if (args[0] === 'show') return ok(fx.yaml);
      if (args[0] === 'merge-base') return ok();
      assert.equal(args[0], 'push');
      fx.tagged = true;
    } else if (cmd === 'gh') {
      if (args[1] === 'view') return fx.release ? ok(JSON.stringify(fx.release)) : { status: 1, stderr: 'release not found' };
      if (args[1] === 'list') return ok(JSON.stringify(fx.runs));
      if (args[1] === 'create' || args[1] === 'upload') fx.release = { isDraft: true, assets };
    } else {
      assert.equal(cmd, 'python3');
      if (args.includes('--require-absent') && fx.published) return { status: 1, stderr: 'Already published' };
      return ok('verified');
    }
    fx.writes.push([cmd, ...args]);
    return ok();
  }
  fx.preview = action => stage(action, '--dry-run', exec);
  fx.apply = (action, preview = fx.preview(action)) => stage(action, preview.fingerprint, exec);
  return fx;
}

test('one manual Ubuntu job publishes approved bytes without builds or propagation waits', () => {
  assert.match(yaml, /\non:\n  workflow_dispatch:\n(?:    [^\n]*\n|\n)+permissions:/);
  assert.equal(yaml.match(/runs-on:/g).length, 1);
  assert.match(yaml, /runs-on: ubuntu-24.04/);
  assert.match(yaml, /timeout-minutes: 15/);
  assert.doesNotMatch(yaml, /verify_only|pnpm install|\bnpm pack\b|time\.sleep|cargo build|workflow_call/);
  assert.match(yaml, /'approved' \/ f'grepmax-/);
  assert.match(yaml, /'npm', 'publish', str\(archive\)/);
});

test('draft preview is read-only and the approved stage pushes only its tag and creates a draft', t => {
  const fx = fixture(t);
  fx.release = null;
  fx.tagged = false;
  const preview = fx.preview('draft');
  assert.equal(preview.missing, 7);
  assert.deepEqual(fx.writes, []);
  fx.apply('draft', preview);
  assert.deepEqual(fx.writes.map(w => w.slice(0, 2)), [['git', 'push'], ['gh', 'release']]);
  assert.equal(fx.writes[0].at(-1), commit + ':refs/tags/' + tag);
  assert.ok(fx.writes[1].includes('--draft'));
  assert.ok(fx.writes[1].includes('--verify-tag'));
});

test('partial draft recovery uploads only missing files and a complete draft needs no write', t => {
  const fx = fixture(t);
  const missing = fx.release.assets.pop();
  fx.apply('draft');
  fx.apply('draft');
  assert.equal(fx.writes.length, 1);
  assert.equal(fx.writes[0][2], 'upload');
  assert.equal(fx.writes[0].at(-1), path.join(fx.dir, missing.name));
  assert.ok(!fx.writes[0].includes('--clobber'));
});

test('approval cannot cross stages, modified archives and tag push triggers fail closed', t => {
  const fx = fixture(t);
  assert.throws(() => fx.apply('publish', fx.preview('draft')), /inputs changed/);
  fx.yaml = yaml.replace('  workflow_dispatch:', '  push:\n  workflow_dispatch:');
  assert.throws(() => fx.preview('draft'), /manual publication/);
  fx.yaml = yaml;
  fx.release.assets[0].digest = 'sha256:changed';
  assert.throws(() => fx.preview('publish'), /changed GitHub asset/);
  fs.appendFileSync(path.join(fx.dir, fx.assets[0].name), 'x');
  assert.throws(() => fx.preview('draft'), /Invalid release asset/);
  assert.deepEqual(fx.writes, []);
});

test('only publication dispatches, and registry recovery never runs a job', t => {
  const fx = fixture(t);
  fx.apply('publish');
  assert.deepEqual(fx.writes[0].slice(0, 4), ['gh', 'workflow', 'run', 'release.yml']);
  assert.throws(() => fx.apply('verify'), /still a draft/);
  fx.release.isDraft = false;
  fx.runs = [{ status: 'in_progress' }];
  assert.throws(() => fx.apply('publish'), /already active/);
  fx.runs = [{ status: 'completed', conclusion: 'success', displayTitle: 'Publish grepmax ' + version }];
  assert.throws(() => fx.apply('publish'), /successful/);
  fx.runs = [];
  fx.published = true;
  assert.throws(() => fx.apply('publish'), /Already published/);
  assert.equal(fx.apply('verify').verified, 'verified');
  assert.equal(fx.writes.length, 1);
});
