#!/usr/bin/env node
// Builds every release platform from this checkout and assembles the results
// for packing. Linux builds run here; macOS builds here on a Mac, else over ssh.
//
//   node scripts/build-natives.cjs --check            report missing build tools
//   node scripts/build-natives.cjs --out <dir>        build and assemble
//
// Machine settings stay out of the repo:
//   GMAX_MAC_HOST  or  git config gmax.macHost    ssh host that builds macOS arm64
//   GMAX_MAC_ENV   or  git config gmax.macEnv     settings for that host's build
//   git config gmax.buildPath                     folders added to PATH (zig)
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { PLATFORMS } = require('./gmaxd-acceptance.cjs');
const { stage } = require('./stage-gmaxd.cjs');

const ROOT = path.resolve(__dirname, '..');
const USAGE = 'Usage: node scripts/build-natives.cjs --check | --out <dir> [--maintenance <dir>]';

function setting(root, name, variable) {
  if (process.env[variable]) return process.env[variable];
  const result = spawnSync('git', ['-C', root, 'config', '--get', name], { encoding: 'utf8' });
  return result.status === 0 ? result.stdout.trim() : '';
}

function buildEnv(root) {
  const extra = [...setting(root, 'gmax.buildPath', 'GMAX_BUILD_PATH').split(':'), path.join(os.homedir(), '.cargo/bin')]
    .filter(dir => dir && fs.existsSync(dir));
  const env = { ...process.env, PATH: [...extra, process.env.PATH].join(':') };
  const host = setting(root, 'gmax.macHost', 'GMAX_MAC_HOST');
  const macEnv = setting(root, 'gmax.macEnv', 'GMAX_MAC_ENV');
  if (host) env.GMAX_MAC_HOST = host;
  if (macEnv) env.GMAX_MAC_ENV = macEnv;
  return env;
}

// Returns what this machine lacks, so a release can stop before it starts.
function missingTools(root = ROOT, env = buildEnv(root)) {
  const has = (command, args) => spawnSync(command, args, { env, stdio: 'ignore', timeout: 30_000 }).status === 0;
  const missing = [];
  if (!has('cargo', ['--version'])) missing.push('cargo');
  if (!has('zig', ['version'])) missing.push('zig (put its folder in git config gmax.buildPath)');
  if (!has('cargo-zigbuild', ['--version'])) missing.push('cargo-zigbuild');
  if (!has('docker', ['info'])) missing.push('a running docker (the musl build)');
  if (!(os.platform() === 'darwin' && os.arch() === 'arm64')) {
    if (!env.GMAX_MAC_HOST) missing.push('a Mac to build on (git config gmax.macHost <ssh host>)');
    else if (!has('ssh', ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', env.GMAX_MAC_HOST, 'test -x "$HOME/.cargo/bin/cargo"']))
      missing.push(`ssh to ${env.GMAX_MAC_HOST} with cargo installed`);
  }
  return missing;
}

function buildNatives({ root = ROOT, out, maintenanceDir, log = console.log }) {
  const env = buildEnv(root);
  const results = path.join(out, 'results');
  const assembled = path.join(out, 'assembled');
  for (const key of Object.keys(PLATFORMS)) {
    log(`==> Building ${key}`);
    const build = spawnSync('sh', [path.join(root, 'scripts/build-gmaxd.sh'), key],
      { cwd: root, env, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 64 * 1024 ** 2 });
    if (build.status !== 0) throw new Error(`The ${key} build failed`);
    const binary = build.stdout.trim().split('\n').at(-1);
    // stage() runs cargo metadata, which needs the same PATH as the build.
    const staged = spawnSync('node', [path.join(root, 'scripts/stage-gmaxd.cjs'), '--platform', key, '--binary', binary,
      '--source', root, '--out', results], { cwd: root, env, stdio: ['ignore', 'inherit', 'inherit'] });
    if (staged.status !== 0) throw new Error(`Could not stage the ${key} build`);
  }
  const args = [path.join(root, 'scripts/assemble-gmaxd.mjs'), '--results', results, '--out', assembled];
  if (maintenanceDir) args.push('--maintenance', maintenanceDir);
  const assembly = spawnSync('node', args, { cwd: root, env, stdio: ['ignore', 'inherit', 'inherit'] });
  if (assembly.status !== 0) throw new Error('Could not assemble the native builds');
  return assembled;
}

module.exports = { buildEnv, buildNatives, missingTools };
if (require.main === module) {
  try {
    const argv = process.argv.slice(2);
    if (argv.length === 1 && argv[0] === '--check') {
      const missing = missingTools();
      if (missing.length) throw new Error(`Missing: ${missing.join('; ')}`);
      console.log('Build tools are ready.');
    } else {
      const options = {};
      for (let i = 0; i < argv.length; i += 2) {
        if (!['--out', '--maintenance'].includes(argv[i]) || !argv[i + 1]) throw new Error(USAGE);
        options[argv[i] === '--out' ? 'out' : 'maintenanceDir'] = path.resolve(argv[i + 1]);
      }
      if (!options.out) throw new Error(USAGE);
      buildNatives(options);
    }
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
