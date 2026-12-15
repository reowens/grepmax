#!/usr/bin/env node
// After `npm version` has pushed v<version>: rebuild the archive the way
// release.yml rebuilds it, pack the 7 native gmax platform packages that
// scripts/assemble-gmaxd.mjs --release assembled, write the source receipt,
// attach all of them to a draft GitHub release and print the release.yml
// dispatch.
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const { spawnSync } = require('node:child_process');

const REPO = 'reowens/grepmax';
const NATIVE_FILES = ['manifest.json', 'acceptance.json', 'THIRD-PARTY-NOTICES.txt',
  'gmax-bounded-maintenance-darwin-arm64', 'gmax-bounded-maintenance-linux-x64'];
const GMAXD_PLATFORMS = ['darwin-arm64', 'linux-x64-gnu', 'linux-arm64-gnu', 'linux-x64-musl', 'linux-arm64-musl', 'win32-x64-msvc', 'win32-arm64-msvc'];
const USAGE = 'Usage: node scripts/release-draft.cjs [--dry-run] [--dispatch] [--native <dir>] [--gmaxd <dir>] [--out <dir>] [--notes-file <file>]';

function parseArgs(argv) {
  const options = { dryRun: false, dispatch: false, native: undefined, gmaxd: undefined, out: undefined, notesFile: undefined };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--dry-run') options.dryRun = true;
    else if (arg === '--dispatch') options.dispatch = true;
    else if (['--native', '--gmaxd', '--out', '--notes-file'].includes(arg) && argv[i + 1] && !argv[i + 1].startsWith('--')) {
      options[{ '--native': 'native', '--gmaxd': 'gmaxd', '--out': 'out', '--notes-file': 'notesFile' }[arg]] = path.resolve(argv[++i]);
    } else throw new Error(USAGE);
  }
  return options;
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: 'utf8', maxBuffer: 64 * 1024 ** 2, shell: false, ...options });
  return { status: result.error ? 127 : result.status, stdout: result.stdout ?? '', stderr: result.stderr ?? (result.error?.message || '') };
}

function must(command, args, options, exec = run) {
  const result = exec(command, args, options);
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout).trim().split('\n').filter(Boolean).pop() ?? `exit ${result.status}`;
    throw new Error(`${command} ${args[0]} failed: ${detail}`);
  }
  return result.stdout;
}

// release.yml is the contract, so its pinned toolchain is read from it.
function releaseToolchain(root) {
  const workflow = fs.readFileSync(path.join(root, '.github/workflows/release.yml'), 'utf8');
  const node = workflow.match(/node-version:\s*['"]([0-9.]+)['"]/)?.[1];
  const pnpm = workflow.match(/pnpm\/action-setup@[\s\S]*?version:\s*['"]([0-9.]+)['"]/)?.[1];
  const npm = workflow.match(/npm install --global npm@([0-9.]+)/)?.[1];
  if (!node || !pnpm || !npm) throw new Error('release.yml no longer names its node, npm and pnpm versions');
  return { node, npm, pnpm };
}

// npm is the packer, so it must match exactly. The tar bytes come from npm's
// own JavaScript; a node patch release changes only gzip, which release.yml
// tolerates once the uncompressed tar matches. Node major.minor must match.
function toolchainRefusal(actual, expected) {
  if (actual.npm !== expected.npm) return `npm ${actual.npm} differs from release.yml's npm ${expected.npm}; the packer must match exactly`;
  const [major, minor] = expected.node.split('.');
  const [actualMajor, actualMinor] = actual.node.replace(/^v/, '').split('.');
  if (actualMajor !== major || actualMinor !== minor) return `node ${actual.node} differs from release.yml's node ${expected.node} beyond a patch release`;
  return null;
}

function nativeRefusal(nativeDir) {
  const missing = NATIVE_FILES.filter(name => !fs.statSync(path.join(nativeDir, name), { throwIfNoEntry: false })?.isFile());
  return missing.length ? `Qualified native artifacts missing in ${nativeDir}: ${missing.join(', ')}` : null;
}

// What assemble-gmaxd.mjs writes: the manifest, the acceptance and 1
// package folder per platform. Their contents are checked by
// prepare-gmaxd-manifest.cjs --required in the build.
function gmaxdRefusal(gmaxdDir) {
  const isFile = file => fs.statSync(file, { throwIfNoEntry: false })?.isFile();
  const missing = ['manifest.json', 'acceptance.json'].filter(name => !isFile(path.join(gmaxdDir, name)))
    .concat(GMAXD_PLATFORMS.filter(key => !isFile(path.join(gmaxdDir, key, 'package.json'))).map(key => `${key}/`));
  return missing.length ? `Assembled native gmax packages missing in ${gmaxdDir}: ${missing.join(', ')}; run scripts/assemble-gmaxd.mjs --release` : null;
}

// npm 11 prints a list of packed packages; npm 12 prints them keyed by name.
function packMetadata(text) {
  const parsed = JSON.parse(text);
  return Array.isArray(parsed) ? parsed[0] : Object.values(parsed)[0];
}

// Each check returns 1 plain refusal line, or null when the release may proceed.
function checkPreconditions({ root, nativeDir, gmaxdDir, toolchain, git = (...args) => run('git', ['-C', root, ...args]) }) {
  const version = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')).version;
  const tag = `v${version}`;
  if (git('diff', '--quiet').status !== 0 || git('diff', '--cached', '--quiet').status !== 0) {
    return { refusal: 'The working tree has uncommitted changes; commit or set them aside first' };
  }
  const tagged = git('rev-parse', '--verify', '--quiet', `${tag}^{commit}`);
  const head = git('rev-parse', 'HEAD').stdout.trim();
  if (tagged.status !== 0) return { refusal: `Tag ${tag} does not exist; run npm version first` };
  const commit = tagged.stdout.trim();
  if (commit !== head) return { refusal: `HEAD ${head.slice(0, 12)} is not ${tag} (${commit.slice(0, 12)}); check out the release tag` };
  const native = nativeRefusal(nativeDir);
  if (native) return { refusal: native };
  const gmaxd = gmaxdRefusal(gmaxdDir);
  if (gmaxd) return { refusal: gmaxd };
  const toolchainLine = toolchainRefusal(toolchain.actual, toolchain.expected);
  if (toolchainLine) return { refusal: toolchainLine };
  return { refusal: null, version, tag, commit };
}

function remoteRefusal({ tag, commit, git, gh }) {
  const listed = git('ls-remote', '--tags', 'origin', `refs/tags/${tag}`, `refs/tags/${tag}^{}`);
  if (listed.status !== 0) return `Could not read tags from origin: ${listed.stderr.trim().split('\n').pop()}`;
  const refs = Object.fromEntries(listed.stdout.trim().split('\n').filter(Boolean).map(line => line.split('\t').reverse()));
  const remote = refs[`refs/tags/${tag}^{}`] ?? refs[`refs/tags/${tag}`];
  if (!remote) return `Tag ${tag} is not on origin; push it first`;
  if (remote !== commit) return `Tag ${tag} on origin points at ${remote.slice(0, 12)}, not ${commit.slice(0, 12)}`;
  const existing = gh(['release', 'view', tag, '--repo', REPO, '--json', 'isDraft']);
  if (existing.status === 0) return `Release ${tag} already exists on ${REPO}`;
  if (!/not found/i.test(existing.stderr)) return `Could not check for an existing release: ${existing.stderr.trim().split('\n').pop() || `gh exit ${existing.status}`}`;
  return null;
}

// `platforms` names each native package's archive and SHA-256; release.yml
// verifies and publishes them before the main package.
function receiptText({ version, commit, archive, sha256, platforms }) {
  const receipt = { version, sourceCommit: commit, gitTag: `v${version}`, archive, sha256 };
  if (platforms) receipt.platforms = Object.fromEntries(platforms.map(p => [p.name, { archive: p.archive, sha256: p.sha256 }]));
  return `${JSON.stringify(receipt, null, 2)}\n`;
}

function releaseCreateArgs({ tag, version, archivePath, receiptPath, notesFile, platforms = [] }) {
  return ['release', 'create', tag, '--draft', '--verify-tag', '--repo', REPO, '--title', `grepmax ${version}`,
    ...(notesFile ? ['--notes-file', notesFile] : ['--notes', '']), archivePath, ...platforms.map(p => p.archivePath), receiptPath];
}

function dispatchArgs({ version, commit, sha256 }) {
  return ['workflow', 'run', 'release.yml', '--repo', REPO, '--ref', 'main',
    '-f', `version=${version}`, '-f', `source_commit=${commit}`, '-f', `archive_sha256=${sha256}`];
}

function shellLine(args) {
  return ['gh', ...args].map(arg => /^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replace(/'/g, `'\\''`)}'`).join(' ');
}

function sha256File(file) {
  const digest = crypto.createHash('sha256');
  const descriptor = fs.openSync(file, 'r');
  try {
    const buffer = Buffer.alloc(8 * 1024 ** 2);
    for (let read; (read = fs.readSync(descriptor, buffer)) > 0;) digest.update(buffer.subarray(0, read));
  } finally { fs.closeSync(descriptor); }
  return digest.digest('hex');
}

function tarSha256(file) {
  return crypto.createHash('sha256').update(zlib.gunzipSync(fs.readFileSync(file), { maxOutputLength: 2 * 1024 ** 3 })).digest('hex');
}

// Mirrors release.yml's build step on a clean export of the tagged commit,
// so ignored or untracked files in this checkout never reach the archive.
function buildRelease({ root, commit, version, nativeDir, gmaxdDir, outDir, pnpm, log = () => {} }) {
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'grepmax-release-'));
  try {
    const source = path.join(work, 'source');
    const native = path.join(work, 'native');
    fs.mkdirSync(source);
    fs.mkdirSync(native);
    log(`Exporting ${commit.slice(0, 12)} to ${source}`);
    must('git', ['-C', root, 'archive', '--format=tar', '-o', path.join(work, 'source.tar'), commit]);
    must('tar', ['-xf', path.join(work, 'source.tar'), '-C', source]);
    for (const name of NATIVE_FILES) fs.copyFileSync(path.join(nativeDir, name), path.join(native, name));
    const gmaxd = path.join(work, 'gmaxd');
    fs.mkdirSync(gmaxd);
    for (const name of ['manifest.json', 'acceptance.json']) fs.copyFileSync(path.join(gmaxdDir, name), path.join(gmaxd, name));
    const inSource = { cwd: source, stdio: ['ignore', 'pipe', 'pipe'] };
    log('Installing locked build tools');
    must(pnpm[0], [...pnpm.slice(1), 'install', '--frozen-lockfile', '--ignore-scripts'], inSource);
    log('Building');
    must('node', ['scripts/prepare-lance-runtime.cjs'], inSource);
    must(pnpm[0], [...pnpm.slice(1), 'exec', 'tsc'], inSource);
    for (const name of ['dist/bin.js', 'dist/index.js', 'dist/launcher.js']) fs.chmodSync(path.join(source, name), 0o755);
    must('node', ['scripts/prepare-bounded-runtime.cjs', native, 'dist/vendor/maintenance', '--required'], inSource);
    must('node', ['scripts/prepare-gmaxd-manifest.cjs', path.join(gmaxd, 'manifest.json'), '--required'], inSource);
    log('Packing');
    fs.mkdirSync(outDir, { recursive: true });
    const metadata = packMetadata(must('npm', ['pack', '--ignore-scripts', '--json', '--pack-destination', outDir], inSource));
    const archive = `grepmax-${version}.tgz`;
    if (metadata.filename !== archive || metadata.name !== 'grepmax' || metadata.version !== version) {
      throw new Error(`npm pack produced ${metadata.filename}, expected ${archive}`);
    }
    const packed = new Set(metadata.files.map(file => file.path));
    const absent = NATIVE_FILES.filter(name => !packed.has(`dist/vendor/maintenance/${name}`));
    absent.push(...['manifest.json', 'acceptance.json'].filter(name => !packed.has(`dist/vendor/gmaxd/${name}`)).map(name => `dist/vendor/gmaxd/${name}`));
    if (absent.length) throw new Error(`Archive lacks native payloads: ${absent.join(', ')}`);
    const archivePath = path.join(outDir, archive);
    const platforms = packPlatforms({ gmaxdDir, version, outDir, log });
    return { archive, archivePath, sha256: sha256File(archivePath), tarSha256: tarSha256(archivePath), platforms };
  } finally { fs.rmSync(work, { recursive: true, force: true }); }
}

// Packs each assembled platform package after checking its binary against
// the manifest the main archive carries, so the 8 archives describe 1 build.
function packPlatforms({ gmaxdDir, version, outDir, log = () => {} }) {
  const manifest = JSON.parse(fs.readFileSync(path.join(gmaxdDir, 'manifest.json'), 'utf8'));
  const checked = GMAXD_PLATFORMS.map(key => {
    const dir = path.join(gmaxdDir, key);
    const entry = manifest.binaries?.[key];
    const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'));
    if (!entry || pkg.name !== entry.package || pkg.version !== version) throw new Error(`${dir} is not ${entry?.package ?? key}@${version}`);
    if (sha256File(path.join(dir, entry.file)) !== entry.sha256) throw new Error(`${dir}/${entry.file} does not match the manifest`);
    return { dir, pkg };
  });
  return checked.map(({ dir, pkg }) => {
    log(`Packing ${pkg.name}`);
    const metadata = packMetadata(must('npm', ['pack', '--ignore-scripts', '--json', '--pack-destination', outDir], { cwd: dir, stdio: ['ignore', 'pipe', 'pipe'] }));
    const archive = `${pkg.name}-${version}.tgz`;
    if (metadata.filename !== archive) throw new Error(`npm pack produced ${metadata.filename}, expected ${archive}`);
    const archivePath = path.join(outDir, archive);
    return { name: pkg.name, archive, archivePath, sha256: sha256File(archivePath) };
  });
}

// gmax keeps every dependency at its latest release by upgrading it, and a
// release never waits on one: a newer release, or a registry the check could
// not read, is printed so the next upgrade takes it.
function runVersionCheck(root) {
  return run('node', [path.join(root, 'scripts/check-versions.cjs')], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
}

function versionNotice(result) {
  if (result.status === 0) return null;
  const lines = `${result.stdout}\n${result.stderr}`.split('\n').map(line => line.trim()).filter(Boolean);
  return lines.length ? lines.join('\n') : `The dependency version check exited ${result.status}`;
}

function main(argv, { root = path.resolve(__dirname, '..'), exec = run, build = buildRelease, checkVersions = runVersionCheck, print = console.log } = {}) {
  const options = parseArgs(argv);
  const nativeDir = options.native ?? path.join(root, 'lance-maintenance/artifacts');
  const gmaxdDir = options.gmaxd ?? path.join(root, 'npm');
  const expected = releaseToolchain(root);
  const required = (command, args, extra) => must(command, args, extra, exec);
  const version = command => exec(command, ['--version']).stdout.trim();
  const pnpm = ['npm', 'exec', '--yes', `--package=pnpm@${expected.pnpm}`, '--', 'pnpm'];
  const actual = { node: version('node'), npm: version('npm') };
  const git = (...args) => exec('git', ['-C', root, ...args]);
  const gh = args => exec('gh', args);
  const checked = checkPreconditions({ root, nativeDir, gmaxdDir, toolchain: { actual, expected }, git });
  if (checked.refusal) throw new Error(checked.refusal);
  const remote = remoteRefusal({ ...checked, git, gh });
  if (remote) throw new Error(remote);
  const versions = versionNotice(checkVersions(root));
  if (versions) print(`==> Upgrade next (the release continues):\n${versions.replace(/^/gm, '    ')}`);
  const pnpmVersion = required(pnpm[0], [...pnpm.slice(1), '--version'], { cwd: os.tmpdir() }).trim();
  if (pnpmVersion !== expected.pnpm) throw new Error(`pnpm ${pnpmVersion} differs from release.yml's pnpm ${expected.pnpm}`);
  print(`==> ${checked.tag} at ${checked.commit}; node ${actual.node}, npm ${actual.npm}, pnpm ${pnpmVersion} (release.yml: node ${expected.node})`);

  const outDir = options.out ?? fs.mkdtempSync(path.join(os.tmpdir(), `grepmax-${checked.tag}-`));
  const built = build({ root, ...checked, nativeDir, gmaxdDir, outDir, pnpm, log: line => print(`==> ${line}`) });
  const receiptPath = path.join(outDir, 'release-SOURCE-ARTIFACT.json');
  fs.writeFileSync(receiptPath, receiptText({ ...checked, ...built }));
  print(`==> Archive ${built.archivePath}\n    sha256 ${built.sha256}\n    uncompressed tar sha256 ${built.tarSha256}`);
  for (const p of built.platforms ?? []) print(`==> Archive ${p.archivePath}\n    sha256 ${p.sha256}`);
  print(`==> Receipt ${receiptPath}`);

  const create = releaseCreateArgs({ ...checked, ...built, receiptPath, notesFile: options.notesFile });
  const dispatch = dispatchArgs({ ...checked, ...built });
  if (options.dryRun) {
    print(`==> Dry run: no GitHub writes. Would run:\n    ${shellLine(create)}`);
  } else {
    required('gh', create);
    const view = JSON.parse(required('gh', ['release', 'view', checked.tag, '--repo', REPO, '--json', 'isDraft,assets']));
    const digests = Object.fromEntries(view.assets.map(asset => [asset.name, asset.digest]));
    if (!view.isDraft || digests[built.archive] !== `sha256:${built.sha256}` || digests['release-SOURCE-ARTIFACT.json'] !== `sha256:${sha256File(receiptPath)}` ||
        (built.platforms ?? []).some(p => digests[p.archive] !== `sha256:${p.sha256}`)) {
      throw new Error(`Draft ${checked.tag} does not hold the built archives and receipt; inspect it before dispatching`);
    }
    print(`==> Draft ${checked.tag} holds the archives and receipt with matching digests`);
  }
  print(`==> Dispatch:\n    ${shellLine(dispatch)}`);
  if (options.dispatch && !options.dryRun) {
    required('gh', dispatch);
    print('==> release.yml dispatched');
  }
  return { ...checked, ...built, receiptPath };
}

module.exports = { parseArgs, releaseToolchain, toolchainRefusal, nativeRefusal, gmaxdRefusal, checkPreconditions, remoteRefusal,
  versionNotice, packMetadata, receiptText, releaseCreateArgs, dispatchArgs, shellLine, buildRelease, packPlatforms, tarSha256, main,
  NATIVE_FILES, GMAXD_PLATFORMS, REPO };
if (require.main === module) {
  try { main(process.argv.slice(2)); } catch (error) { console.error(error.message); process.exitCode = 1; }
}
