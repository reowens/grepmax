#!/usr/bin/env node
// Repository-only handover. Preview never invokes npm, the CLI or a service action.
'use strict';
const fs = require('node:fs');
const { join, resolve, dirname, basename, isAbsolute } = require('node:path');
const { spawnSync } = require('node:child_process');

const PACKAGE = 'lib/node_modules/grepmax';
const ENTRY = PACKAGE + '/dist/gmax';
const PAYLOAD = PACKAGE + '/native/bin/gmaxd';
const LABEL = 'com.grepmax.gmax';
const UNIT = 'gmax.service';
const ALIASES = ['bin/gmax', 'bin/grepmax'];
const TARGET = '../' + ENTRY;
const check = (ok, why) => { if (!ok) throw Error(why); };
const stat = path => fs.lstatSync(path, { throwIfNoEntry: false });
function read(path) {
  const s = stat(path);
  if (!s) return null;
  check(s.isFile() && s.uid === process.getuid(), 'Expected an owned regular file at ' + path);
  return fs.readFileSync(path, path.endsWith('.plist') ? 'base64' : 'utf8');
}
function link(path) {
  const s = stat(path);
  if (!s) return null;
  check(s.isSymbolicLink(), 'Refusing to overwrite ' + path);
  return fs.readlinkSync(path);
}
function command(bin, ...args) {
  const r = spawnSync(bin, args, { encoding: 'utf8', cwd: '/', timeout: bin === 'npm' || args[0] === '--version' ? 180000 : 10000 });
  if (r.error) throw r.error;
  if (r.status !== 0) throw Error(bin + ' ' + args[0] + ' failed: ' + r.stderr.trim());
  return r.stdout.trim();
}
function nativePin(prefix, path) {
  return isAbsolute(path) && dirname(path) === join(prefix, 'lib/gmaxd') && /^gmaxd-[a-f0-9]+$/.test(basename(path));
}
function recognize(prefix, argv) {
  const [program, ...args] = argv;
  const node = isAbsolute(program) && basename(program) === 'node';
  const entry = node ? args.shift() : program;
  const legacy = entry === join(prefix, PACKAGE, 'dist/bin.js');
  const packaged = [...ALIASES, ENTRY].some(name => entry === join(prefix, name));
  check(node ? legacy : legacy || packaged || nativePin(prefix, entry), 'Service is outside the selected npm prefix or uses an unknown executable');
  check(['watch --daemon', 'watch --daemon --read-only'].includes(args.join(' ')), 'Custom watch arguments require manual migration');
  return packaged ? argv : [join(prefix, 'bin/gmax'), ...args];
}
function systemdArgs(raw) {
  const match = /^\{ path=(\S+) ; argv\[\]=([^;]+) ; ignore_errors=no(?: ; [^{}]*)? \}$/.exec(raw);
  check(match && match[2].startsWith(match[1] + ' '), 'Unsupported or multiple ExecStart commands');
  return match[2].split(' ');
}

function migration({ home = process.env.HOME, platform = process.platform, run = command, readExe = fs.readlinkSync,
                     configDir = process.env.XDG_CONFIG_HOME || join(home, '.config') } = {}) {
  check(['linux', 'darwin'].includes(platform), 'Unsupported service manager');
  const linux = platform === 'linux';
  const config = join(home, '.gmax/config.json');
  const userDir = join(configDir, 'systemd/user');
  const plist = join(home, 'Library/LaunchAgents/' + LABEL + '.plist');
  const service = linux ? join(userDir, UNIT + '.d/99-grepmax-native.conf') : plist;
  const domain = 'gui/' + process.getuid();
  const systemctl = (...args) => run('systemctl', '--user', ...args);
  const prop = name => systemctl('show', UNIT, '-p', name, '--value');
  function live() {
    if (linux) {
      const state = prop('ActiveState');
      const pid = Number(prop('MainPID'));
      let executable = null;
      if (pid > 0) {
        try { executable = readExe('/proc/' + pid + '/exe'); } catch { /* reported as unknown */ }
      }
      return { state, pid, executable };
    }
    let info;
    try { info = run('launchctl', 'print', domain + '/' + LABEL); }
    catch (err) {
      if (/could not find service/i.test(err.message)) return { state: 'inactive' };
      throw err;
    }
    check(info.includes('path = ' + plist + '\n'), 'Another launch agent owns this label');
    const pid = Number(info.match(/^\s*pid = (\d+)/m)?.[1]);
    return { state: pid ? 'active' : 'loaded but stopped', pid };
  }
  function inspect(prefix) {
    check(isAbsolute(prefix) && prefix === resolve(prefix) && !/[\s%"$\\]/.test(prefix) && prefix !== '/',
      'Supply an absolute, normalized service prefix without spaces or expansion characters');
    const pkg = join(prefix, PACKAGE);
    const privatePrefix = !(stat(prefix)?.mode & 0o011);
    for (const path of [prefix, join(prefix, 'bin'), join(prefix, 'lib'), dirname(pkg), pkg]) {
      const s = stat(path);
      if (!s && [pkg, dirname(pkg)].includes(path)) continue;
      check(s?.isDirectory() && s.uid === process.getuid() && ((path !== prefix && privatePrefix) || !(s.mode & 0o022)), 'Unsafe or unowned directory ' + path);
    }
    const aliases = ALIASES.map(name => link(join(prefix, name)));
    for (const target of aliases) {
      if (target === null) continue;
      const path = resolve(prefix, 'bin', target);
      check([join(prefix, ENTRY), join(pkg, 'dist/bin.js')].includes(path) || nativePin(prefix, path),
        'Direct or custom installation owns ' + path + '. Leaving it untouched.');
    }
    const before = read(config);
    const settings = JSON.parse(before ?? '{}');
    check(settings && typeof settings === 'object' && !Array.isArray(settings), 'Invalid config.json');
    const pin = settings.gmaxd;
    if (pin) {
      check(typeof pin === 'string' && (nativePin(prefix, pin) || pin === join(prefix, PAYLOAD)),
        'Custom gmaxd override requires manual migration at ' + config);
      delete settings.gmaxd;
    }
    const after = pin ? JSON.stringify(settings, null, 2) + '\n' : before;
    const original = read(service);
    let argv, env, agent;
    if (linux) {
      check(prop('LoadState') === 'loaded' && prop('FragmentPath') === join(userDir, UNIT),
        'Expected a loaded user gmax.service under ' + userDir);
      argv = systemdArgs(prop('ExecStart'));
      env = prop('Environment');
    } else {
      agent = JSON.parse(run('plutil', '-convert', 'json', '-o', '-', plist));
      argv = agent.ProgramArguments;
      check(agent.Label === LABEL && (!agent.Program || agent.Program === argv[0]), 'Unexpected launch agent');
      env = Object.keys(agent.EnvironmentVariables || {}).join(' ');
    }
    check(!/\bGMAX_(?:HOME|PACKAGE_ROOT|SECONDARY_STORE)\b/.test(env), 'Service has a custom Gmax environment');
    const next = recognize(prefix, argv);
    const change = next !== argv;
    if (linux && change) check(original === null, 'Conflicting override ' + service);
    let updated = original;
    if (change && linux) {
      updated = '[Service]\nExecStart=\nExecStart="' + next[0] + '" ' + next.slice(1).join(' ') + '\n';
    } else if (change) {
      // Replace only the arguments in a temporary copy during installation.
      updated = null;
    }
    const current = live();
    check(['active', 'inactive'].includes(current.state), 'Service is transitioning or loaded but stopped');
    const report = { prefix, argv, next, ...current, aliases, pin: pin ?? null, target: join(prefix, PAYLOAD) };
    return { report, home, service, before, after, original, updated, program: !!agent?.Program,
      hadPackage: !!stat(pkg), previousInode: stat(pkg)?.ino, change };
  }

  function allowed(prefix) {
    check(run(join(prefix, ENTRY), '--service-start-allowed') === 'allowed', 'Host quarantine or startup approval unavailable');
  }
  function start(plan, restoring = false, onRestart = () => {}) {
    if (linux) {
      if (plan.change) systemctl('daemon-reload');
      const expected = restoring ? plan.report.argv : plan.report.next;
      check(systemdArgs(prop('ExecStart')).join(' ') === expected.join(' '), 'Unexpected effective ExecStart after reload');
      if (plan.report.state === 'active') {
        onRestart();
        systemctl('restart', UNIT);
      }
    } else if (plan.report.state === 'active') {
      const loaded = live().state !== 'inactive';
      onRestart();
      if (loaded) run('launchctl', 'bootout', domain + '/' + LABEL);
      run('launchctl', 'bootstrap', domain, plist);
    }
  }
  function ready({ prefix, target, state, pid }, version) {
    if (state !== 'active') return;
    for (let i = 0; i < 30; i++) {
      const now = live();
      if (now.pid && now.pid !== pid && (!linux || now.executable === target)) {
        try { if (run(join(prefix, ENTRY), '--service-version') === version) return; }
        catch { /* socket may not yet exist */ }
      }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1000);
    }
    throw Error('New service executable and IPC version were not confirmed');
  }
  function save(path, value, symbolic = false) {
    if (value === null) return fs.rmSync(path, { force: true });
    const dir = dirname(path);
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    check(stat(dir).isDirectory(), 'Refusing redirected directory ' + dir);
    const tmp = fs.mkdtempSync(join(dir, '.grepmax-'));
    const out = join(tmp, 'new');
    try {
      if (symbolic) fs.symlinkSync(value, out);
      else {
        fs.writeFileSync(out, value, { mode: 0o600, encoding: path.endsWith('.plist') ? 'base64' : 'utf8' });
        if (stat(path)) fs.chmodSync(out, stat(path).mode & 0o777);
      }
      fs.renameSync(out, path);
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  }
  function switchFiles(plan, restore) {
    const { prefix, aliases } = plan.report;
    const update = (path, old, next, symbolic = false) => {
      if (old === next) return;
      const current = symbolic ? link(path) : read(path);
      check(current === old || current === next, 'Concurrent change to ' + path);
      const value = restore ? old : next;
      if (current !== value) save(path, value, symbolic);
    };
    if (plan.change) update(service, plan.original, plan.updated);
    update(config, plan.before, plan.after);
    ALIASES.forEach((name, i) => update(join(prefix, name), aliases[i], TARGET, true));
  }
  function revert(backup, plan, restarted) {
    const pkg = join(plan.report.prefix, PACKAGE);
    const old = join(backup, 'previous');
    const installed = stat(pkg)?.ino === plan.inode;
    if (!installed && !stat(old)) return;
    let safe = true;
    if (restarted) {
      try { allowed(plan.report.prefix); } catch { safe = false; }
    }
    if (installed) fs.renameSync(pkg, join(backup, 'removed'));
    if (stat(old)) fs.renameSync(old, pkg);
    switchFiles(plan, true);
    if (restarted && safe) start(plan, true);
    else if (linux && plan.change) systemctl('daemon-reload');
    if (!safe) throw Error('Files restored but startup denied. Inspect the service manually.');
  }
  function restore(backup) {
    check(isAbsolute(backup) && /^\.grepmax-backup-[\w-]+$/.test(basename(backup)), 'Expected an absolute backup directory');
    const s = stat(backup);
    check(s?.isDirectory() && s.uid === process.getuid() && !(s.mode & 0o077), 'Expected a private backup');
    const plan = JSON.parse(read(join(backup, 'state.json')));
    const { prefix } = plan.report;
    check(dirname(backup) === prefix && plan.home === home && service === plan.service, 'Backup belongs to another installation');
    const current = inspect(prefix);
    check(stat(join(prefix, PACKAGE))?.ino === plan.inode && !stat(join(backup, 'removed')) &&
      stat(join(backup, 'previous'))?.ino === plan.previousInode &&
      current.original === plan.updated && current.before === plan.after &&
      current.report.aliases.every(a => a === TARGET) && current.report.state === plan.report.state &&
      current.report.argv.join(' ') === plan.report.next.join(' '), 'Installation changed since migration. Inspect manually.');
    allowed(prefix);
    revert(backup, plan, true);
  }
  function install(prefix, version) {
    check(/^\d+\.\d+\.\d+(?:-[\w.-]+)?$/.test(version), 'Expected an exact release version');
    const plan = inspect(prefix);
    const stage = fs.mkdtempSync(join(prefix, '.grepmax-stage-'));
    try {
      run('npm', 'pack', '--min-release-age=0', '--prefer-online', '--pack-destination', stage, 'grepmax@' + version);
      run('npm', 'install', '-g', '--prefix', stage, join(stage, 'grepmax-' + version + '.tgz'), '--prefer-online');
      check(run(join(stage, ENTRY), '--version') === version, 'Staged CLI returned an unexpected version');
      allowed(stage);
      check(JSON.stringify(inspect(prefix)) === JSON.stringify(plan), 'Service or configuration changed while staging');
      if (!linux && plan.change) {
        const copy = join(stage, 'agent.plist');
        fs.copyFileSync(plist, copy);
        run('plutil', '-replace', 'ProgramArguments', '-json', JSON.stringify(plan.report.next), copy);
        if (plan.program) run('plutil', '-replace', 'Program', '-string', plan.report.next[0], copy);
        plan.updated = read(copy);
      }
      const pkg = join(prefix, PACKAGE);
      const staged = join(stage, PACKAGE);
      check(stat(staged)?.isDirectory() && stat(join(stage, PAYLOAD))?.isFile(), 'Incomplete staged installation');
      plan.inode = stat(staged).ino;
      const backup = fs.mkdtempSync(join(prefix, '.grepmax-backup-'));
      fs.writeFileSync(join(backup, 'state.json'), JSON.stringify(plan), { mode: 0o600 });
      console.error('Migration backup: ' + backup);
      let restarted = false;
      try {
        check(stat(pkg)?.ino === plan.previousInode, 'Package changed during migration');
        if (plan.hadPackage) fs.renameSync(pkg, join(backup, 'previous'));
        else fs.mkdirSync(dirname(pkg), { recursive: true });
        fs.renameSync(staged, pkg);
        switchFiles(plan, false);
        allowed(prefix);
        start(plan, false, () => { restarted = true; });
        ready(plan.report, version);
        return backup;
      } catch (err) {
        try { revert(backup, plan, restarted); }
        catch (rollback) { throw Error(err.message + '. Recovery needs attention: ' + rollback.message); }
        throw err;
      }
    } finally {
      fs.rmSync(stage, { recursive: true, force: true });
    }
  }
  return { preview: prefix => inspect(prefix).report, install, restore };
}

if (require.main === module) {
  try {
    const args = process.argv.slice(2);
    const tool = migration();
    if (args[0] === '--preview') {
      check(args.length === 3 && args[1] === '--prefix', 'Expected --preview --prefix /absolute/prefix');
      args.shift();
    }
    if (args.length === 2 && args[0] === '--prefix') {
      console.log(JSON.stringify(tool.preview(args[1]), null, 2));
    } else {
      check(!process.env.GMAX_HOME && !process.env.GMAX_PACKAGE_ROOT && !process.env.GMAX_SECONDARY_STORE, 'Unset custom Gmax environment variables first');
      if (args.length === 2 && args[0] === '--restore') tool.restore(args[1]);
      else if (args.length === 5 && args[0] === '--install' && args[1] === '--prefix' && args[3] === '--version') {
        tool.install(args[2], args[4]);
      } else throw Error('Usage: node scripts/migrate-service.cjs --preview --prefix /absolute/prefix | --restore /absolute/backup');
    }
  } catch (err) {
    console.error(err.message);
    process.exitCode = 1;
  }
}
module.exports = { migration, recognize, systemdArgs };
