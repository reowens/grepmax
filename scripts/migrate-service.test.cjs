'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const { join } = require('node:path');
const { migration, recognize } = require('./migrate-service.cjs');

function fixture(t, { legacy = false, active = true, mac = false } = {}) {
  const home = fs.mkdtempSync(join(os.tmpdir(), 'gms-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const configDir = join(home, '.config');
  const prefix = join(home, '.local');
  const config = join(home, '.gmax/config.json');
  const pkg = join(prefix, 'lib/node_modules/grepmax');
  const bin = join(prefix, 'bin/gmax');
  const pin = join(prefix, 'lib/gmaxd/gmaxd-7d51c0db');
  const unit = join(configDir, 'systemd/user/gmax.service');
  const dropin = unit + '.d/99-grepmax-native.conf';
  const plist = join(home, 'Library/LaunchAgents/com.grepmax.gmax.plist');
  for (const dir of ['.local/bin', '.local/lib/gmaxd', '.gmax', '.config/systemd/user', 'Library/LaunchAgents', pkg.slice(home.length + 1)]) {
    fs.mkdirSync(join(home, dir), { recursive: true, mode: 0o700 });
  }
  fs.writeFileSync(join(pkg, 'old'), 'old');
  fs.writeFileSync(unit, '[Service]\nCPUQuota=35%\n');
  fs.writeFileSync(config, JSON.stringify({ gmaxd: pin, keep: true }), { mode: 0o600 });
  fs.writeFileSync(pin, 'native');
  const original = legacy ? '../lib/node_modules/grepmax/dist/bin.js' : '../lib/gmaxd/gmaxd-7d51c0db';
  fs.symlinkSync(original, bin);
  const argv = [...(legacy ? ['/usr/bin/node', join(pkg, 'dist/bin.js')] : [bin]), 'watch', '--daemon'];
  fs.writeFileSync(plist, JSON.stringify({ Label: 'com.grepmax.gmax', ProgramArguments: argv, Nice: 12 }));
  const calls = [];
  const fx = { home, prefix, pkg, config, pin, bin, unit, dropin, original, calls, plist };
  let pid = active ? 123 : 0;
  function run(cmd, ...args) {
    calls.push([cmd, ...args].join(' '));
    if (cmd === 'systemctl') {
      if (args[1] === 'daemon-reload') return '';
      if (args[1] === 'restart') {
        pid++;
        if (fx.fail && pid === 124) throw Error('failed restart');
        return '';
      }
      const parts = fs.existsSync(dropin) ? [bin, 'watch', '--daemon'] : argv;
      return {
        LoadState: 'loaded', ActiveState: active ? 'active' : 'inactive', MainPID: String(pid),
        FragmentPath: unit, Environment: 'PATH=/usr/bin:/bin',
        ExecStart: '{ path=' + parts[0] + ' ; argv[]=' + parts.join(' ') + ' ; ignore_errors=no ; pid=' + pid + ' ; status=0 }',
      }[args[4]];
    }
    if (cmd === 'launchctl' && args[0] === 'print') throw Error('Could not find service');
    if (cmd === 'plutil') {
      if (args[0] === '-convert') return fs.readFileSync(plist, 'utf8');
      const path = args.at(-1);
      const result = JSON.parse(fs.readFileSync(path));
      result.ProgramArguments = JSON.parse(args[3]);
      fs.writeFileSync(path, JSON.stringify(result));
      return '';
    }
    if (cmd === 'npm') {
      if (args[0] === 'install') {
        const staged = join(args[3], 'lib/node_modules/grepmax/native/bin');
        fs.mkdirSync(staged, { recursive: true });
        fs.writeFileSync(join(staged, 'gmaxd'), 'new');
      }
      return '';
    }
    assert.match(cmd, /\/dist\/gmax$/);
    if (args[0] === '--service-start-allowed') return fx.denied ? 'denied' : 'allowed';
    if (args[0] === '--version' || args[0] === '--service-version') return fx.wrong ? '1.0.0' : '2.0.0';
    throw Error('Unexpected command');
  }
  const readExe = () => pid === 123 ? join(prefix, 'lib/gmaxd/gmaxd-7bbb366b') : join(pkg, 'native/bin/gmaxd');
  fx.tool = migration({ home, configDir, run, readExe, platform: mac ? 'darwin' : 'linux' });
  return fx;
}

test('linux-host preview distinguishes pinned alias from running binary without any write or launch', t => {
  const f = fixture(t);
  fs.chmodSync(join(f.prefix, 'bin'), 0o775);
  const p = f.tool.preview(f.prefix);
  assert.match(p.executable, /7bbb366b$/);
  assert.deepEqual(p.aliases, [f.original, null]);
  assert.equal(p.pin, f.pin);
  assert.ok(f.calls.every(line => line.startsWith('systemctl --user show ')));
  assert.deepEqual(fs.readdirSync(f.prefix).sort(), ['bin', 'lib']);
});

for (const legacy of [false, true]) {
  test((legacy ? 'Node command' : 'linux-host pin') + ' migrates and restores only the selected installation', t => {
    const f = fixture(t, { legacy });
    const backup = f.tool.install(f.prefix, '2.0.0');
    assert.equal(fs.statSync(backup).mode & 0o077, 0);
    assert.equal(fs.readlinkSync(f.bin), '../lib/node_modules/grepmax/dist/gmax');
    assert.equal(fs.existsSync(f.dropin), legacy);
    assert.match(fs.readFileSync(f.unit, 'utf8'), /CPUQuota=35%/);
    assert.deepEqual(JSON.parse(fs.readFileSync(f.config)), { keep: true });
    assert.equal(fs.readFileSync(f.pin, 'utf8'), 'native');
    assert.ok(f.calls.some(line => line.endsWith('--service-version')));
    f.tool.restore(backup);
    assert.equal(fs.readlinkSync(f.bin), f.original);
    assert.equal(fs.existsSync(f.dropin), false);
    assert.equal(fs.existsSync(join(f.pkg, 'old')), true);
    assert.equal(JSON.parse(fs.readFileSync(f.config)).gmaxd, f.pin);
    assert.equal(f.calls.filter(line => line.includes(' restart ')).length, 2);
  });
}

test('staging errors and quarantine leave the old service undisturbed', t => {
  const f = fixture(t);
  f.denied = true;
  assert.throws(() => f.tool.install(f.prefix, '2.0.0'), /quarantine/);
  f.wrong = true;
  assert.throws(() => f.tool.install(f.prefix, '2.0.0'), /unexpected version/);
  assert.equal(fs.readlinkSync(f.bin), f.original);
  assert.ok(!f.calls.some(line => line.includes(' restart ')));
});

test('a failed handover restores package, command and pin before restarting the old service', t => {
  const f = fixture(t, { legacy: true });
  f.fail = true;
  assert.throws(() => f.tool.install(f.prefix, '2.0.0'), /failed restart/);
  assert.equal(fs.readlinkSync(f.bin), f.original);
  assert.equal(fs.existsSync(f.dropin), false);
  assert.equal(fs.existsSync(join(f.pkg, 'old')), true);
  assert.equal(JSON.parse(fs.readFileSync(f.config)).gmaxd, f.pin);
  assert.equal(f.calls.filter(line => line.includes(' restart ')).length, 2);
});

test('unloaded launch agent retains custom keys, restores original bytes and stays unloaded', t => {
  const f = fixture(t, { legacy: true, active: false, mac: true });
  const old = fs.readFileSync(f.plist);
  const backup = f.tool.install(f.prefix, '2.0.0');
  const agent = JSON.parse(fs.readFileSync(f.plist));
  assert.deepEqual(agent.ProgramArguments, [f.bin, 'watch', '--daemon']);
  assert.equal(agent.Nice, 12);
  f.tool.restore(backup);
  assert.deepEqual(fs.readFileSync(f.plist), old);
  assert.ok(!f.calls.some(line => line.match(/boot(out|strap)/)));
});

test('unknown commands, direct links and post-migration edits are not overwritten', t => {
  const f = fixture(t, { active: false });
  assert.throws(() => recognize(f.prefix, ['/usr/bin/node', '/tmp/custom.js', 'watch', '--daemon']));
  const other = join(f.prefix, 'bin/grepmax');
  fs.symlinkSync('../lib/gmax/current/bin/gmaxd', other);
  assert.throws(() => f.tool.install(f.prefix, '2.0.0'), /Direct or custom/);
  fs.unlinkSync(other);
  const backup = f.tool.install(f.prefix, '2.0.0');
  fs.writeFileSync(f.config, '{}');
  assert.throws(() => f.tool.restore(backup), /changed/);
  assert.equal(fs.readFileSync(f.config, 'utf8'), '{}');
  assert.ok(!f.calls.some(line => line.includes(' restart ')));
});
