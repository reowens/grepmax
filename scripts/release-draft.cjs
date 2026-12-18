#!/usr/bin/env node
// Release HEAD under the package version: build every platform, pack one npm package and the
// GitHub downloads, create the draft and, with --dispatch, start release.yml.
const { archiveName } = require('./native-download.cjs');
const crypto = require('node:crypto');
const { MANIFEST, EXECUTABLE, hashFile: sha256File, regularFile, verifyAssets } = require('./gmax-assets.cjs');
const { PLATFORMS } = require('./gmaxd-acceptance.cjs');
const { buildNatives } = require('./build-natives.cjs');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const { spawnSync } = require('node:child_process');

const REPO = 'reowens/grepmax';
const NATIVE_FILES = ['manifest.json', 'acceptance.json', 'THIRD-PARTY-NOTICES.txt',
  'gmax-bounded-maintenance-darwin-arm64', 'gmax-bounded-maintenance-linux-x64'];
const GMAXD_PLATFORMS = Object.keys(PLATFORMS);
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

// Local packing uses the publication client and the repository package manager.
function releaseToolchain(root) {
  const workflow = fs.readFileSync(path.join(root, '.github/workflows/release.yml'), 'utf8');
  const node = workflow.match(/node-version:\s*['"]([0-9.]+)['"]/)?.[1];
  const manager = JSON.parse(fs.readFileSync(path.join(root, 'package.json'))).packageManager;
  const pnpm = /^pnpm@([0-9.]+)$/.exec(manager)?.[1];
  const npm = workflow.match(/npm install --global npm@([0-9.]+)/)?.[1];
  if (!node || !pnpm || !npm) throw new Error('Missing Node, npm or pnpm version pin');
  return { node, npm, pnpm };
}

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

// What assemble-gmaxd.mjs writes: the manifest and 1 payload folder per platform.
function gmaxdRefusal(gmaxdDir) {
  const isFile = file => fs.statSync(file, { throwIfNoEntry: false })?.isFile();
  const missing = ['manifest.json'].filter(name => !isFile(path.join(gmaxdDir, name)))
    .concat(GMAXD_PLATFORMS.filter(key => !isFile(path.join(gmaxdDir, key, MANIFEST))).map(key => `${key}/`));
  return missing.length ? `Assembled native gmax payloads missing in ${gmaxdDir}: ${missing.join(', ')}` : null;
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
  // The binaries compile from this tree, so an uncommitted source file counts too.
  if (git('diff', '--quiet', '--', '.', ':!docs').status !== 0 || git('diff', '--cached', '--quiet').status !== 0 ||
    git('ls-files', '--others', '--exclude-standard', '--', 'crates/gmaxd').stdout.trim()) {
    return { refusal: 'The working tree has uncommitted changes; commit or set them aside first' };
  }
  const tagged = git('rev-parse', '--verify', '--quiet', `${tag}^{commit}`);
  const head = git('rev-parse', 'HEAD').stdout.trim();
  if (tagged.status !== 0) return { refusal: `Tag ${tag} does not exist; run npm version first` };
  const native = nativeRefusal(nativeDir);
  if (native) return { refusal: native };
  const gmaxd = gmaxdDir && gmaxdRefusal(gmaxdDir);
  if (gmaxd) return { refusal: gmaxd };
  const toolchainLine = toolchainRefusal(toolchain.actual, toolchain.expected);
  if (toolchainLine) return { refusal: toolchainLine };
  return { refusal: null, version, tag, commit: head };
}

// An existing draft is refilled; a public release is only dispatched again,
// with the files it already has.
function remoteState({ tag, git, gh }) {
  const listed = git('ls-remote', '--tags', 'origin', `refs/tags/${tag}`, `refs/tags/${tag}^{}`);
  if (listed.status !== 0) return { refusal: `Could not read tags from origin: ${listed.stderr.trim().split('\n').pop()}` };
  const refs = Object.fromEntries(listed.stdout.trim().split('\n').filter(Boolean).map(line => line.split('\t').reverse()));
  const remote = refs[`refs/tags/${tag}^{}`] ?? refs[`refs/tags/${tag}`] ?? null;
  const existing = gh(['release', 'view', tag, '--repo', REPO, '--json', 'isDraft']);
  if (existing.status === 0) return { remote, release: JSON.parse(existing.stdout).isDraft ? 'draft' : 'public' };
  if (/not found/i.test(existing.stderr)) return { remote, release: null };
  return { refusal: `Could not check for an existing release: ${existing.stderr.trim().split('\n').pop() || `gh exit ${existing.status}`}` };
}

// release.yml runs from main on GitHub, so a committed fix has to be there
// before a dispatch.
function pushMain(git) {
  if (git('rev-parse', '--abbrev-ref', 'HEAD').stdout.trim() !== 'main') return;
  const pushed = git('push', 'origin', 'main');
  if (pushed.status !== 0) throw new Error(`Could not push main: ${pushed.stderr.trim().split('\n').pop()}`);
}

// An unpublished tag follows HEAD, so a committed fix is released under the
// same version.
function tagHead({ tag, version, commit, remote, git }) {
  const check = (result, what) => {
    if (result.status !== 0) throw new Error(`Could not ${what}: ${result.stderr.trim().split('\n').pop()}`);
    return result.stdout.trim();
  };
  const local = check(git('rev-parse', `${tag}^{commit}`), `read tag ${tag}`);
  if (local !== commit) check(git('tag', '-f', '-a', tag, '-m', version, commit), `move tag ${tag}`);
  if (remote !== commit) check(git('push', '--force', 'origin', `refs/tags/${tag}`), `push tag ${tag}`);
}

function downloadTable(platforms) {
  return Object.fromEntries(platforms.map(({ key, archive, size, sha256 }) => [key, { archive, size, sha256 }]));
}

function receiptText({ version, commit, archive, sha256, platforms }) {
  const receipt = { version, sourceCommit: commit, gitTag: `v${version}`, archive, sha256 };
  if (platforms) receipt.downloads = downloadTable(platforms);
  return `${JSON.stringify(receipt, null, 2)}\n`;
}

function releaseCreateArgs({ tag, version, archivePath, receiptPath, notesFile, platforms = [] }) {
  return ['release', 'create', tag, '--draft', '--verify-tag', '--repo', REPO, '--title', `grepmax ${version}`,
    ...(notesFile ? ['--notes-file', notesFile] : ['--notes', '']), archivePath, ...platforms.map(p => p.archivePath), receiptPath];
}

function dispatchArgs({ version, sha256 }) {
  return ['workflow', 'run', 'release.yml', '--repo', REPO, '--ref', 'main',
    '-f', `version=${version}`, '-f', `archive_sha256=${sha256}`];
}

function shellLine(args) {
  return ['gh', ...args].map(arg => /^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replace(/'/g, `'\\''`)}'`).join(' ');
}

function tarSha256(file) {
  return crypto.createHash('sha256').update(zlib.gunzipSync(fs.readFileSync(file), { maxOutputLength: 2 * 1024 ** 3 })).digest('hex');
}

// Pack locally from a clean export of the tagged commit,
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
    fs.copyFileSync(path.join(gmaxdDir, 'manifest.json'), path.join(gmaxd, 'manifest.json'));
    const inSource = { cwd: source, stdio: ['ignore', 'pipe', 'pipe'] };
    log('Installing locked build tools');
    must(pnpm[0], [...pnpm.slice(1), 'install', '--frozen-lockfile', '--ignore-scripts'], inSource);
    log('Preparing native wrapper');
    must('node', ['scripts/prepare-bounded-runtime.cjs', native, path.join(work, 'helpers'), '--required'], inSource);
    must('node', ['scripts/prepare-gmaxd-manifest.cjs', path.join(gmaxd, 'manifest.json'), '--required'], inSource);
    fs.mkdirSync(outDir, { recursive: true });
    const platforms = packPlatforms({ gmaxdDir, version, outDir, log, helpers: path.join(work, 'helpers') });
    const table = path.join(work, 'downloads.json');
    fs.writeFileSync(table, JSON.stringify(downloadTable(platforms)));
    must('node', ['scripts/prepare-npm-entry.cjs', table], inSource);
    log('Packing grepmax');
    const metadata = packMetadata(must('npm', ['pack', '--ignore-scripts', '--json', '--pack-destination', outDir], inSource));
    const archive = `grepmax-${version}.tgz`;
    if (metadata.filename !== archive || metadata.name !== 'grepmax' || metadata.version !== version) {
      throw new Error(`npm pack produced ${metadata.filename}, expected ${archive}`);
    }
    const packed = new Set(metadata.files.map(file => file.path));
    const required = ['dist/gmax', 'scripts/postinstall.js', 'scripts/native-download.cjs', 'scripts/gmax-assets.cjs',
      ...['manifest.json', 'downloads.json'].map(name => `dist/vendor/gmaxd/${name}`)];
    for (const name of required) if (!packed.has(name)) throw new Error(`Missing npm file: ${name}`);
    for (const name of packed) {
      if ((name.startsWith('dist/') && !required.includes(name)) || name.startsWith('native/'))
        throw new Error(`Unexpected npm payload: ${name}`);
    }
    const archivePath = path.join(outDir, archive);
    return { archive, archivePath, sha256: sha256File(archivePath), tarSha256: tarSha256(archivePath), platforms };
  } finally { fs.rmSync(work, { recursive: true, force: true }); }
}

function checkHelperGlibc(file, exec = run) {
  // Existing helper receipts pin bytes but predate the application's glibc floor.
  const tool = process.platform === 'darwin' ? 'greadelf' : 'readelf';
  const info = must(tool, ['--version-info', '--wide', file], { env: { ...process.env, LC_ALL: 'C' } }, exec);
  const versions = [...info.matchAll(/\bName:\s+GLIBC_(\S+)/g)].map(m => m[1]);
  if (!versions.length) throw Error('Cannot determine the Linux x64 maintenance helper glibc requirements');
  // Report the highest requirement even when the ELF lists older ones first.
  for (const version of versions.sort((a, b) => b.localeCompare(a, 'en', { numeric: true }))) {
    const [major, minor, patch = 0] = version.split('.').map(Number);
    if (!/^\d+\.\d+(?:\.\d+)?$/.test(version) || major !== 2 || minor > 28 || (minor === 28 && patch > 0))
      throw Error(`Linux x64 maintenance helper requires GLIBC_${version}. Rebuild for glibc 2.28 before packing.`);
  }
}

// Only inventory-listed regular files go into a GitHub archive. Match the
// helper for this host to the separately qualified maintenance artifacts.
function packPlatforms({ gmaxdDir, version, outDir, log = () => {}, helpers }) {
  const manifest = JSON.parse(fs.readFileSync(regularFile(gmaxdDir, 'manifest.json')));
  if (manifest.version !== version) throw new Error('Native manifest version mismatch');
  const checked = GMAXD_PLATFORMS.map(key => {
    const dir = path.join(gmaxdDir, key);
    const entry = manifest.binaries?.[key];
    if (entry?.file !== EXECUTABLE || sha256File(regularFile(dir, EXECUTABLE)) !== entry.sha256)
      throw new Error(`${dir}/${EXECUTABLE} does not match the manifest`);
    return { key, dir };
  });
  return checked.map(({ key, dir }) => {
    const assets = verifyAssets(dir, manifest, key);
    if (key === 'linux-x64-gnu')
      checkHelperGlibc(regularFile(dir, 'dist/vendor/maintenance/gmax-bounded-maintenance-linux-x64'));
    const helper = { 'linux-x64-gnu': 'linux-x64', 'darwin-arm64': 'darwin-arm64' }[key];
    if (helper && helpers) {
      for (const name of NATIVE_FILES.filter(n => !n.startsWith('gmax-bounded-') || n.endsWith(helper))) {
        const record = assets.files.find(f => f.path === 'dist/vendor/maintenance/' + name);
        if (record?.sha256 !== sha256File(regularFile(helpers, name)))
          throw new Error(`Missing or mismatched qualified helper for ${key}: ${name}`);
      }
    }
    const archive = archiveName(version, key);
    const archivePath = path.resolve(outDir, archive);
    const files = [MANIFEST, ...assets.files.map(f => f.path)];
    if (files.some(f => f.startsWith('-'))) throw new Error('Invalid archive path');
    log(`Packing GitHub asset ${archive}`);
    must('tar', ['-czf', archivePath, '--', ...files], {
      cwd: dir, env: { PATH: '/usr/bin:/bin', COPYFILE_DISABLE: '1' },
    });
    return { key, archive, archivePath, size: fs.statSync(archivePath).size, sha256: sha256File(archivePath) };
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

function main(argv, { root = path.resolve(__dirname, '..'), exec = run, build = buildRelease, natives = buildNatives, checkVersions = runVersionCheck, print = console.log } = {}) {
  const options = parseArgs(argv);
  const nativeDir = options.native ?? path.join(root, 'lance-maintenance/artifacts');
  const expected = releaseToolchain(root);
  const required = (command, args, extra) => must(command, args, extra, exec);
  const version = command => exec(command, ['--version']).stdout.trim();
  const pnpm = ['npm', 'exec', '--yes', `--package=pnpm@${expected.pnpm}`, '--', 'pnpm'];
  const actual = { node: version('node'), npm: version('npm') };
  const git = (...args) => exec('git', ['-C', root, ...args]);
  const gh = args => exec('gh', args);
  const checked = checkPreconditions({ root, nativeDir, gmaxdDir: options.gmaxd, toolchain: { actual, expected }, git });
  if (checked.refusal) throw new Error(checked.refusal);
  const remote = remoteState({ ...checked, git, gh });
  if (remote.refusal) throw new Error(remote.refusal);
  const show = ['release', 'view', checked.tag, '--repo', REPO, '--json', 'isDraft,assets'];
  const work = fs.mkdtempSync(path.join(os.tmpdir(), `grepmax-${checked.tag}-`));

  if (remote.release === 'public') {
    // The downloads are already public, so publish those files and build nothing.
    if (!options.dispatch) throw new Error(`Release ${checked.tag} is already public; add --dispatch to publish it to npm`);
    required('gh', ['release', 'download', checked.tag, '--repo', REPO, '--pattern', 'release-SOURCE-ARTIFACT.json', '--dir', work]);
    const receipt = JSON.parse(fs.readFileSync(path.join(work, 'release-SOURCE-ARTIFACT.json'), 'utf8'));
    if (!options.dryRun) {
      pushMain(git);
      required('gh', dispatchArgs({ ...checked, sha256: receipt.sha256 }));
    }
    print(options.dryRun ? '==> Dry run: would dispatch release.yml for the public release' : '==> release.yml dispatched');
    return { ...checked, sha256: receipt.sha256 };
  }

  const versions = versionNotice(checkVersions(root));
  if (versions) print(`==> Upgrade next (the release continues):\n${versions.replace(/^/gm, '    ')}`);
  const pnpmVersion = required(pnpm[0], [...pnpm.slice(1), '--version'], { cwd: os.tmpdir() }).trim();
  if (pnpmVersion !== expected.pnpm) throw new Error(`pnpm ${pnpmVersion} differs from package.json's pnpm ${expected.pnpm}`);
  print(`==> ${checked.tag} at ${checked.commit}; node ${actual.node}, npm ${actual.npm}, pnpm ${pnpmVersion}`);

  const gmaxdDir = options.gmaxd ?? natives({ root, out: path.join(work, 'native'), maintenanceDir: nativeDir, log: print });
  const outDir = options.out ?? path.join(work, 'release');
  const built = build({ root, ...checked, nativeDir, gmaxdDir, outDir, pnpm, log: line => print(`==> ${line}`) });
  const receiptPath = path.join(outDir, 'release-SOURCE-ARTIFACT.json');
  fs.writeFileSync(receiptPath, receiptText({ ...checked, ...built }));
  print(`==> Archive ${built.archivePath}\n==> Receipt ${receiptPath}`);

  const create = releaseCreateArgs({ ...checked, ...built, receiptPath, notesFile: options.notesFile });
  const dispatch = dispatchArgs({ ...checked, ...built });
  if (options.dryRun) {
    print(`==> Dry run: no GitHub writes. Would run:\n    ${shellLine(create)}\n    ${shellLine(dispatch)}`);
    return { ...checked, ...built, receiptPath };
  }
  pushMain(git);
  tagHead({ ...checked, remote: remote.remote, git });
  const files = [built.archivePath, ...(built.platforms ?? []).map(p => p.archivePath), receiptPath];
  required('gh', remote.release === 'draft' ? ['release', 'upload', checked.tag, '--clobber', '--repo', REPO, ...files] : create);
  const view = JSON.parse(required('gh', show));
  const uploaded = Object.fromEntries(view.assets.map(asset => [asset.name, asset.digest]));
  if (!view.isDraft || view.assets.length !== files.length || files.some(file => uploaded[path.basename(file)] !== `sha256:${sha256File(file)}`)) {
    throw new Error(`Draft ${checked.tag} does not hold the files just built; inspect it before dispatching`);
  }
  print(`==> Draft ${checked.tag} holds the archives and receipt`);
  if (options.dispatch) {
    required('gh', dispatch);
    print('==> release.yml dispatched');
  } else print(`==> Dispatch:\n    ${shellLine(dispatch)}`);
  return { ...checked, ...built, receiptPath };
}

module.exports = { parseArgs, releaseToolchain, toolchainRefusal, nativeRefusal, gmaxdRefusal, checkPreconditions, remoteState,
  versionNotice, packMetadata, receiptText, releaseCreateArgs, dispatchArgs, shellLine, buildRelease, packPlatforms, tarSha256, main,
  checkHelperGlibc, NATIVE_FILES, GMAXD_PLATFORMS, REPO };
if (require.main === module) {
  try { main(process.argv.slice(2)); } catch (error) { console.error(error.message); process.exitCode = 1; }
}
