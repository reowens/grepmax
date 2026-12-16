const test = require('node:test');
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, readlinkSync, rmSync, symlinkSync } = require('node:fs');
const net = require('node:net');
const { tmpdir } = require('node:os');
const { dirname, join, resolve } = require('node:path');

const repository = resolve(__dirname, '..');
const script = join(repository, 'scripts/postrelease.sh');
const VERSION = '9.9.9';
const NATIVE_OPTIONS = '--prefer-online';

const stub = (body) => `#!/usr/bin/env bash\necho "$*" >> "$STUB_LOG/$(basename "$0").log"\n${body}\n`;

function fixture() {
  const root = mkdtempSync(join(tmpdir(), 'gpr-'));
  const home = join(root, 'home'), bin = join(root, 'bin'), logs = join(root, 'logs');
  const unitNode = join(root, 'unit-node/bin'), prefix = join(root, 'unit-prefix');
  for (const dir of [home, bin, logs, unitNode, prefix, join(home, '.gmax')]) mkdirSync(dir, { recursive: true, mode: 0o700 });
  const write = (path, body) => writeFileSync(path, body, { mode: 0o755 });
  write(join(bin, 'systemctl'), stub(`
case "$*" in
  *"-p LoadState"*) [ "$STUB_UNIT" = absent ] && echo not-found || echo loaded ;;
  *"-p ActiveState"*) [ "$STUB_UNIT" = active ] && echo active || echo inactive ;;
  *"-p UnitFileState"*) [ "$STUB_UNIT" = absent ] || echo enabled ;;
  *"-p ExecStart"*) [ "$STUB_UNIT" = absent ] && exit 0
    if [ "$STUB_EXEC" != legacy ]; then echo "{ path=$STUB_PREFIX/bin/gmax ; argv[]=$STUB_PREFIX/bin/gmax watch --daemon ; ignore_errors=no }"
    else echo "{ path=$STUB_NODE ; argv[]=$STUB_NODE $STUB_PREFIX/lib/node_modules/grepmax/dist/bin.js watch --daemon ; ignore_errors=no }"; fi ;;
  *"-p Environment"*) [ "$STUB_UNIT" = absent ] || echo "PATH=$(dirname "$STUB_NODE"):/usr/bin:/bin GMAX_DAEMON_IDLE_TIMEOUT_MS=0" ;;
  *restart*) exit "\${STUB_RESTART_EXIT:-0}" ;;
esac`));
  write(join(bin, 'npm'), stub('[ "$1" = prefix ] && echo "$STUB_PREFIX"; if [ "$1" = pack ]; then printf wrong > "$5/grepmax-$npm_package_version.tgz"; fi; exit 0'));
  // Model the installed CLI's two private probes with a local socket peer.
  const dist = join(prefix, 'lib/node_modules/grepmax/dist');
  mkdirSync(dist, { recursive: true });
  write(join(dist, 'gmax'), `#!${process.execPath}
const fs = require("node:fs"), home = process.env.HOME + "/.gmax/";
if (process.argv[2] === "--version") {
  console.log(process.env.STUB_INSTALLED_VERSION || process.env.npm_package_version);
} else if (process.argv[2] === "--service-start-allowed") {
  if (fs.existsSync(home + "safety-stop.json")) process.exit(1);
  console.log("allowed");
} else if (process.argv[2] === "--service-version") {
  const c = require("node:net").createConnection(home + "daemon.sock");
  c.on("connect", () => c.write(JSON.stringify({cmd:"ping"}) + String.fromCharCode(10)));
  c.on("data", d => console.log(JSON.parse(d).version));
  c.on("error", () => process.exit(1));
} else fs.appendFileSync(process.env.STUB_LOG + "/gmax.log", process.argv.slice(2).join(" ") + String.fromCharCode(10));
`);
  // npm points the global link at the packaged shell entry.
  write(join(unitNode, 'npm'), '#!/usr/bin/env bash\necho "$*" >> "$STUB_LOG/unit-npm.log"\necho "PATH0=${PATH%%:*}" >> "$STUB_LOG/unit-npm.log"\n[ "$1" = install ] && [ -d "$STUB_PREFIX/bin" ] && ln -sfn ../lib/node_modules/grepmax/dist/gmax "$STUB_PREFIX/bin/gmax"\nexit 0\n');
  write(join(unitNode, 'node'), stub('exit 1'));
  write(join(bin, 'gmax'), stub('exit 0'));
  write(join(bin, 'pgrep'), stub('exit "${STUB_PGREP_EXIT:-1}"'));
  write(join(bin, 'sleep'), stub('exit 0'));
  const log = (name) => {
    const path = join(logs, `${name}.log`);
    return existsSync(path) ? readFileSync(path, 'utf8') : '';
  };
  return { root, home, bin, logs, unitNode, prefix, log };
}

function serveVersion(home, version) {
  const server = net.createServer((conn) => {
    conn.on('data', () => conn.end(JSON.stringify({ ok: true, version }) + '\n'));
  });
  return new Promise((done) => server.listen(join(home, '.gmax/daemon.sock'), () => done(server)));
}

function run(fx, extra, args = []) {
  const env = {
    PATH: `${fx.bin}:${dirname(process.execPath)}:${process.env.PATH}`,
    HOME: fx.home,
    STUB_LOG: fx.logs,
    STUB_NODE: join(fx.unitNode, 'node'),
    STUB_PREFIX: fx.prefix,
    npm_package_version: VERSION,
    ...extra,
  };
  return new Promise((done) => {
    const child = spawn('bash', [script, '--install', ...args], { cwd: repository, env });
    let stdout = '', stderr = '';
    child.stdout.on('data', (d) => { stdout += d; });
    child.stderr.on('data', (d) => { stderr += d; });
    child.on('close', (status) => done({ status, stdout, stderr }));
  });
}

// The unit runs <prefix>/bin/gmax, a relative link to a native binary in
// <prefix>/lib/gmaxd. Node's own executable stands in for it: an ELF whose
// --version answers.
function nativePrefix(fx, target = '../lib/gmaxd/gmaxd-test') {
  for (const dir of ['bin', 'lib/gmaxd', 'lib/node_modules/grepmax/dist']) mkdirSync(join(fx.prefix, dir), { recursive: true });
  writeFileSync(join(fx.prefix, 'lib/node_modules/grepmax/dist/bin.js'), '#!/usr/bin/env node\n', { mode: 0o755 });
  symlinkSync(process.execPath, join(fx.prefix, 'lib/gmaxd/gmaxd-test'));
  symlinkSync(target, join(fx.prefix, 'bin/gmax'));
}

async function withFixture(fn) {
  const fx = fixture();
  try { await fn(fx); } finally { rmSync(fx.root, { recursive: true, force: true }); }
}

test('an active gmax.service unit gets the install in its own prefix and a systemd restart, confirmed over IPC', () =>
  withFixture(async (fx) => {
    const server = await serveVersion(fx.home, VERSION);
    try {
      const result = await run(fx, { STUB_UNIT: 'active' });
      assert.equal(result.status, 0, result.stdout + result.stderr);
      assert.equal(fx.log('npm'), '');
      assert.match(fx.log('unit-npm'), new RegExp(`^pack --min-release-age=0 --prefer-online --pack-destination \\S+ grepmax@${VERSION}$`, 'm'));
      assert.match(fx.log('unit-npm'), new RegExp(`^install -g --prefix ${fx.prefix} \\S+/grepmax-${VERSION}\\.tgz ${NATIVE_OPTIONS}$`, 'm'), 'only the wrapper is installed');
      assert.match(fx.log('unit-npm'), new RegExp(`^PATH0=${fx.unitNode}$`, 'm'));
      assert.match(fx.log('systemctl'), /^--user restart gmax\.service$/m);
      assert.equal(fx.log('gmax'), '');
      assert.equal(fx.log('pgrep'), '');
      assert.match(result.stdout, /daemon serving 9\.9\.9 \(confirmed over IPC\)/);
      assert.equal(result.stderr, '');
    } finally { server.close(); }
  }));

test('an active unit whose daemon never reports the new version warns and still exits 0', () =>
  withFixture(async (fx) => {
    const server = await serveVersion(fx.home, '9.9.8');
    try {
      const result = await run(fx, { STUB_UNIT: 'active' });
      assert.equal(result.status, 0, result.stdout + result.stderr);
      assert.match(fx.log('systemctl'), /^--user restart gmax\.service$/m);
      assert.match(result.stderr, /WARN: daemon reports '9\.9\.8', expected 9\.9\.9\./);
      assert.match(result.stderr, /Restart manually: systemctl --user restart gmax\.service/);
      assert.equal(fx.log('gmax'), '');
    } finally { server.close(); }
  }));

test('a failed systemd restart warns and still exits 0', () =>
  withFixture(async (fx) => {
    const result = await run(fx, { STUB_UNIT: 'active', STUB_RESTART_EXIT: '1' });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(result.stderr, /WARN: systemctl --user restart gmax\.service failed/);
    assert.equal(fx.log('gmax'), '');
  }));

test('an enabled unit that is not running gets the install in its prefix and no restart', () =>
  withFixture(async (fx) => {
    const result = await run(fx, { STUB_UNIT: 'enabled' });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(fx.log('unit-npm'), new RegExp(`--prefix ${fx.prefix} `));
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
    assert.match(result.stdout, /gmax\.service is not active; skipping restart/);
    assert.equal(fx.log('gmax'), '');
  }));

test('under host quarantine the unit gets the install but no restart', () =>
  withFixture(async (fx) => {
    writeFileSync(join(fx.home, '.gmax/safety-stop.json'), '{}');
    const result = await run(fx, { STUB_UNIT: 'active' });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(fx.log('unit-npm'), new RegExp(`--prefix ${fx.prefix} `));
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
    assert.equal(fx.log('gmax'), '');
    assert.match(result.stdout, /Host quarantine is active/);
  }));

test('with no unit the global install and gmax handover run as before, confirmed over IPC', () =>
  withFixture(async (fx) => {
    const server = await serveVersion(fx.home, VERSION);
    try {
      const result = await run(fx, { STUB_UNIT: 'absent', STUB_PGREP_EXIT: '0' });
      assert.equal(result.status, 0, result.stdout + result.stderr);
      assert.match(fx.log('npm'), new RegExp(`^prefix -g\npack --min-release-age=0 --prefer-online --pack-destination \\S+ grepmax@${VERSION}\ninstall -g \\S+/grepmax-${VERSION}\\.tgz ${NATIVE_OPTIONS}\n$`));
      assert.equal(fx.log('unit-npm'), '');
      assert.equal(fx.log('pgrep'), '');
      assert.equal(fx.log('gmax'), 'watch --daemon -b\n');
      assert.doesNotMatch(fx.log('systemctl'), /restart/);
      assert.match(result.stdout, /daemon serving 9\.9\.9 \(confirmed over IPC\)/);
    } finally { server.close(); }
  }));

test('with no unit and a daemon that keeps the old version the plain path warns and exits 0', () =>
  withFixture(async (fx) => {
    const server = await serveVersion(fx.home, '9.9.8');
    try {
      const result = await run(fx, { STUB_UNIT: 'absent' });
      assert.equal(result.status, 0, result.stdout + result.stderr);
      assert.equal(fx.log('gmax'), 'watch --daemon -b\n');
      assert.match(result.stderr, /WARN: daemon reports '9\.9\.8', expected 9\.9\.9\./);
      assert.match(result.stderr, /Restart manually: gmax watch --daemon -b/);
    } finally { server.close(); }
  }));

test('with no unit and no daemon running nothing is restarted', () =>
  withFixture(async (fx) => {
    const result = await run(fx, { STUB_UNIT: 'absent' });
    assert.equal(result.status, 0, result.stdout + result.stderr);
    assert.match(fx.log('npm'), new RegExp(`^prefix -g\npack --min-release-age=0 --prefer-online --pack-destination \\S+ grepmax@${VERSION}\ninstall -g \\S+/grepmax-${VERSION}\\.tgz ${NATIVE_OPTIONS}\n$`));
    assert.equal(fx.log('gmax'), '');
    assert.match(result.stdout, /No daemon running/);
  }));

test('a native pin requires an explicit migration before npm or a restart', () =>
  withFixture(async (fx) => {
    nativePrefix(fx);
    const result = await run(fx, { STUB_UNIT: 'active', STUB_EXEC: 'native' });
    assert.equal(result.status, 1);
    assert.equal(fx.log('npm'), '');
    assert.equal(fx.log('unit-npm'), '');
    assert.equal(readlinkSync(join(fx.prefix, 'bin/gmax')), '../lib/gmaxd/gmaxd-test');
    assert.match(result.stderr, /migrate-service.cjs --preview/);
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
  }));

test('a unit whose gmax link was rolled back to dist/bin.js gets the install in its prefix and the release version', () =>
  withFixture(async (fx) => {
    nativePrefix(fx, '../lib/node_modules/grepmax/dist/bin.js');
    const server = await serveVersion(fx.home, VERSION);
    try {
      const result = await run(fx, { STUB_UNIT: 'active', STUB_EXEC: 'native' });
      assert.equal(result.status, 0, result.stdout + result.stderr);
      assert.match(fx.log('unit-npm'), new RegExp(`^install -g --prefix ${fx.prefix} `, 'm'));
      assert.equal(readlinkSync(join(fx.prefix, 'bin/gmax')), '../lib/node_modules/grepmax/dist/gmax');
      assert.doesNotMatch(result.stdout, /native/);
      assert.match(result.stdout, /daemon serving 9\.9\.9 \(confirmed over IPC\)/);
      assert.equal(result.stderr, '');
    } finally { server.close(); }
  }));

test('direct ownership of either alias blocks the entire install', () =>
  withFixture(async (fx) => {
    nativePrefix(fx, '../lib/node_modules/grepmax/dist/gmax');
    symlinkSync('../lib/gmax/current/bin/gmaxd', join(fx.prefix, 'bin/grepmax'));
    const result = await run(fx, { STUB_UNIT: 'active' });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Direct installation owns/);
    assert.equal(fx.log('unit-npm'), '');
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
  }));

test('a config pin requires migration even if the alias already points at the npm entry', () =>
  withFixture(async (fx) => {
    writeFileSync(join(fx.home, '.gmax/config.json'), JSON.stringify({ gmaxd: '/custom/pin' }));
    const result = await run(fx, { STUB_UNIT: 'active' });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /gmaxd pin/);
    assert.equal(fx.log('unit-npm'), '');
  }));

test('a foreign prefix and a legacy Node service both refuse replacement', () =>
  withFixture(async (fx) => {
    const legacy = await run(fx, { STUB_UNIT: 'active', STUB_EXEC: 'legacy' });
    assert.equal(legacy.status, 1);
    assert.match(legacy.stderr, /Migrate ExecStart/);
    rmSync(join(fx.prefix, 'lib/node_modules/grepmax'), { recursive: true });
    const foreign = await run(fx, { STUB_UNIT: 'enabled', STUB_EXEC: 'native' });
    assert.equal(foreign.status, 1);
    assert.match(foreign.stderr, /Leaving it untouched/);
    assert.equal(fx.log('npm'), '');
    assert.equal(fx.log('unit-npm'), '');
  }));


test('an incomplete native install refuses handover before touching the active unit', () =>
  withFixture(async (fx) => {
    const result = await run(fx, { STUB_UNIT: 'active', STUB_INSTALLED_VERSION: '9.9.8' });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Installed grepmax entry did not report/);
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
    assert.equal(fx.log('gmax'), '');
  }));

test('explicit migration dispatch refuses a direct prefix before npm or service commands', () =>
  withFixture(async (fx) => {
    nativePrefix(fx, '../lib/gmax/current/bin/gmaxd');
    const result = await run(fx, {}, ['--migrate-service', '--prefix', fx.prefix]);
    assert.equal(result.status, 1, result.stdout + result.stderr);
    assert.match(result.stderr, /Direct or custom installation owns/);
    assert.equal(fx.log('npm'), '');
    assert.equal(fx.log('unit-npm'), '');
    assert.equal(fx.log('systemctl'), '');
  }));

test('a different npm archive cannot reach installation or restart', () =>
  withFixture(async (fx) => {
    const result = await run(fx, { STUB_UNIT: 'absent', GMAX_APPROVED_ARCHIVE_SHA256: 'a'.repeat(64) });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /archive differs from approval/);
    assert.doesNotMatch(fx.log('npm'), /^install /m);
    assert.doesNotMatch(fx.log('systemctl'), /restart/);
  }));
