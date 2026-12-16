#!/usr/bin/env node
// Consume a saved bundle. Only the publish stage can request a hosted job.
const { spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { hashFile, regularFile } = require('./gmax-assets.cjs');
const { REPO, GMAXD_PLATFORMS, releaseCreateArgs, dispatchArgs } = require('./release-draft.cjs');

const receiptName = 'release-SOURCE-ARTIFACT.json';
const workflow = '.github/workflows/release.yml';

function bundle(base, version, commit) {
  const dir = path.join(base, 'draft');
  const receiptPath = regularFile(dir, receiptName);
  const r = JSON.parse(fs.readFileSync(receiptPath));
  const tag = 'v' + version;
  if (r.version !== version || r.gitTag !== tag || r.sourceCommit !== commit ||
      r.archive !== `grepmax-${version}.tgz` || Object.keys(r.downloads).length !== GMAXD_PLATFORMS.length)
    throw Error('Receipt differs from the tagged release');
  const receiptSha256 = hashFile(receiptPath);
  const files = new Map([[receiptName, { file: receiptPath, digest: 'sha256:' + receiptSha256 }]]);
  function check(name, record) {
    const file = regularFile(dir, name);
    if (record.archive !== name || hashFile(file) !== record.sha256 ||
        (record !== r && fs.statSync(file).size !== record.size)) throw Error('Invalid release asset ' + name);
    files.set(name, { file, digest: 'sha256:' + record.sha256 });
    return file;
  }
  const archivePath = check(r.archive, r);
  const platforms = GMAXD_PLATFORMS.map(key => ({
    archivePath: check(`gmax-${version}-${key}.tar.gz`, r.downloads[key]),
  }));
  const notesFile = [path.join(dir, 'notes.md'), path.join(base, 'notes.md')].find(f => fs.existsSync(f));
  return { tag, version, commit, receiptPath, receiptSha256, sha256: r.sha256, archivePath, platforms, files, notesFile };
}

function missingAssets(files, assets) {
  const missing = new Map(files);
  for (const asset of assets) {
    if (!missing.has(asset.name) || missing.get(asset.name).digest !== asset.digest)
      throw Error('Unexpected or changed GitHub asset ' + asset.name);
    missing.delete(asset.name);
  }
  return [...missing.values()].map(record => record.file);
}

function run(command, args) {
  const result = spawnSync(command, args, { encoding: 'utf8' });
  if (result.error) throw result.error;
  return result;
}

function stage(action, expected, exec = run) {
  if (!['draft', 'publish', 'verify'].includes(action)) throw Error('Expected draft, publish or verify');
  function call(cmd, ...args) {
    const result = exec(cmd, args);
    if (result.status !== 0) throw Error(result.stderr || result.stdout || cmd + ' failed');
    return result.stdout.trim();
  }
  const git = (...args) => call('git', ...args);
  const gh = (...args) => call('gh', ...args);
  const { version } = JSON.parse(fs.readFileSync('package.json'));
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw Error('Expected a stable version');
  const tag = 'v' + version;
  const ref = 'refs/tags/' + tag;
  const tagObject = git('rev-parse', '--verify', ref);
  const commit = git('rev-parse', '--verify', tagObject + '^{commit}');
  const base = path.join(git('rev-parse', '--absolute-git-dir'), 'local-releases', tag);
  const data = bundle(base, version, commit);
  const repo = ['--repo', REPO];
  const remoteUrl = 'https://github.com/' + REPO + '.git';
  const view = () => {
    const result = exec('gh', ['release', 'view', tag, ...repo, '--json', 'isDraft,assets,url']);
    if (result.status === 0) return JSON.parse(result.stdout);
    if (/release not found/i.test(result.stderr)) return null;
    throw Error(result.stderr || 'Cannot inspect release');
  };
  const remote = Object.fromEntries(git('ls-remote', remoteUrl, ref, ref + '^{}', 'refs/heads/main')
    .split('\n').filter(Boolean).map(line => line.split('\t').reverse()));
  const target = remote[ref + '^{}'] || remote[ref];
  if (target && target !== commit) throw Error('Remote tag points to another commit');
  const release = view();
  const missing = missingAssets(data.files, release?.assets ?? []);
  const main = remote['refs/heads/main'];
  if (action === 'draft') {
    // A tag push uses the workflows from the tagged commit, even on older branches.
    const yaml = git('show', commit + ':' + workflow);
    const triggers = yaml.split('\non:\n')[1]?.split('\npermissions:')[0] ?? '';
    if (git('ls-tree', '-r', '--name-only', commit, '.github/workflows') !== workflow ||
        !/^  workflow_dispatch:\n(?:    [^\n]*\n|\n)+$/.test(triggers))
      throw Error('Tag must contain only the manual publication workflow');
    if (release && !release.isDraft) throw Error('Release is already public');
  } else {
    if (!target || !release || missing.length) throw Error('Complete the tagged draft first');
    if (action === 'verify' && release.isDraft) throw Error('The release is still a draft');
    if (action === 'publish') {
      if (!main) throw Error('Cannot identify remote main');
      git('merge-base', '--is-ancestor', commit, main);
      if (git('show', main + ':' + workflow) !== fs.readFileSync(workflow, 'utf8').trim())
        throw Error('Remote main must contain the reviewed manual publisher');
      const runs = JSON.parse(gh('run', 'list', ...repo, '--workflow', 'release.yml', '--limit', '50',
        '--json', 'displayTitle,status,conclusion'));
      if (runs.some(r => r.status !== 'completed' || (r.displayTitle === 'Publish grepmax ' + version && r.conclusion === 'success')))
        throw Error('Publication already active or successful. Verify locally before requesting another job.');
      call('python3', 'scripts/verify-registry.py', version, data.sha256, '--require-absent');
    }
  }
  const fingerprint = createHash('sha256').update(JSON.stringify([action, commit, tagObject, data.receiptSha256,
    action === 'publish' ? main : null, action === 'draft' && data.notesFile ? hashFile(data.notesFile) : null])).digest('hex');
  if (expected === '--dry-run') return { action, tag, commit, fingerprint, missing: missing.length, receipt: data.receiptSha256, archive: data.sha256 };
  if (expected !== fingerprint) throw Error('Release inputs changed. Preview this stage again.');
  if (action === 'draft') {
    if (!target) git('push', '--no-follow-tags', remoteUrl, tagObject + ':' + ref);
    if (!release) gh(...releaseCreateArgs(data));
    else if (missing.length) gh('release', 'upload', tag, ...repo, ...missing);
    const saved = view();
    if (!saved?.isDraft || missingAssets(data.files, saved.assets).length) throw Error('Draft upload incomplete');
    return { draft: saved.url, assets: saved.assets.length };
  }
  if (action === 'publish') {
    return { dispatched: gh(...dispatchArgs(data)), next: 'Verify public bytes locally after the job finishes.' };
  }
  return { verified: call('python3', 'scripts/verify-registry.py', version, data.sha256), url: release.url };
}

module.exports = { bundle, missingAssets, stage };
if (require.main === module) {
  try {
    const [action, expected, ...extra] = process.argv.slice(2);
    if (extra.length || !expected) throw Error('Preview with <draft|publish|verify> --dry-run first');
    console.log(JSON.stringify(stage(action, expected)));
  } catch (error) { console.error(error.message); process.exitCode = 1; }
}
