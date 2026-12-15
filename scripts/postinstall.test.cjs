'use strict';
// scripts/postinstall.js in a scratch package: the launcher is replaced by a
// hard link to the verified binary only under npm, and is left alone when the
// binary is unavailable, under another package manager, or already linked in.
const test = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const LAUNCHER = (resolution) => `#!/usr/bin/env node
exports.resolveNative = () => (${JSON.stringify(resolution)});
`;

function fixture(resolution) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'gmax-postinstall-'));
  fs.mkdirSync(path.join(root, 'scripts'));
  fs.mkdirSync(path.join(root, 'dist'));
  fs.copyFileSync(path.join(__dirname, 'postinstall.js'), path.join(root, 'scripts', 'postinstall.js'));
  const binary = path.join(root, 'gmaxd');
  fs.writeFileSync(binary, '\x7fELF native', { mode: 0o755 });
  const launcher = path.join(root, 'dist', 'launcher.js');
  fs.writeFileSync(launcher, LAUNCHER(typeof resolution === 'function' ? resolution(binary) : resolution), { mode: 0o755 });
  return { root, binary, launcher };
}

function run(fx, agent) {
  const env = { ...process.env, npm_config_user_agent: agent };
  delete env.GMAX_POSTINSTALL_QUIET;
  return spawnSync(process.execPath, [path.join(fx.root, 'scripts', 'postinstall.js')], { encoding: 'utf8', env });
}

const native = (binary) => ({ kind: 'native', key: 'linux-x64-gnu', binary });

test('under npm the launcher becomes a hard link to the verified binary', { skip: process.platform === 'win32' }, () => {
  const fx = fixture(native);
  try {
    const r = run(fx, 'npm/11.0.0 node/v22.12.0 linux x64');
    assert.equal(r.status, 0);
    assert.match(r.stdout, /verified and linked in/);
    assert.equal(fs.statSync(fx.launcher).ino, fs.statSync(fx.binary).ino);
    assert.deepEqual(fs.readdirSync(path.join(fx.root, 'dist')), ['launcher.js']);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
});

test('a rerun finds the binary already linked in and leaves it', { skip: process.platform === 'win32' }, () => {
  const fx = fixture(native);
  try {
    fs.rmSync(fx.launcher);
    fs.linkSync(fx.binary, fx.launcher);
    const r = run(fx, 'npm/11.0.0 node/v22.12.0 linux x64');
    assert.equal(r.status, 0);
    assert.match(r.stdout, /already linked in/);
    assert.equal(fs.statSync(fx.launcher).ino, fs.statSync(fx.binary).ino);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
});

test('another package manager keeps the launcher', { skip: process.platform === 'win32' }, () => {
  const fx = fixture(native);
  try {
    const r = run(fx, 'pnpm/11.0.0 npm/? node/v22.12.0 linux x64');
    assert.equal(r.status, 0);
    assert.match(r.stdout, /the launcher stays \(not installed by npm\)/);
    assert.match(fs.readFileSync(fx.launcher, 'utf8'), /^#!\/usr\/bin\/env node/);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
});

test('an unavailable binary keeps the launcher and never fails the install', () => {
  const fx = fixture({ kind: 'unavailable', reason: 'grepmax-linux-x64-gnu is not installed' });
  try {
    const r = run(fx, 'npm/11.0.0 node/v22.12.0 linux x64');
    assert.equal(r.status, 0);
    assert.match(r.stdout, /gmax: grepmax-linux-x64-gnu is not installed/);
    assert.match(fs.readFileSync(fx.launcher, 'utf8'), /^#!\/usr\/bin\/env node/);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
});
