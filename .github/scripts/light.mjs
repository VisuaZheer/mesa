import { spawnSync } from 'node:child_process';
import { appendFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const env = process.env;
const upstream = 'biantsh/mesa';
const upstreamGit = 'https://github.com/biantsh/mesa.git';
const buildRef = 'refs/heads/light-build';
const lightRef = 'refs/heads/light';
const mergeIdentity = ['-c', 'user.name=Mesa Light', '-c', 'user.email=mesa-light'];
const stableTag = /^v((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))$/;
const lightVersion = /^((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))-light\.([1-9]\d*)$/;
const issueTitle = 'Mesa Light upstream merge conflict';

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: 'utf8', ...options });
  if (result.error) throw result.error;
  if (result.status === null) throw new Error(command + ' stopped with signal ' + result.signal);
  return result;
}

function checked(command, args, options) {
  const result = run(command, args, options);
  if (result.status !== 0) throw new Error(command + ' ' + args[0] + ' failed: ' + result.stderr.trim());
  return result.stdout;
}

function git(args, options) {
  return checked('git', args, options).trim();
}

function gh(args, options) {
  return checked('gh', args, options).trim();
}

function output(name, value) {
  appendFileSync(env.GITHUB_OUTPUT, name + '=' + value + '\n');
}

function edition(base, tags) {
  const revisions = tags.filter(tag => tag.startsWith('v'))
    .map(tag => lightVersion.exec(tag.slice(1)))
    .filter(match => match?.[1] === base)
    .map(match => BigInt(match[2]));
  return revisions.reduce((max, revision) => revision > max ? revision : max, 0n);
}

function isAncestor(ancestor, head, options) {
  const result = run('git', ['merge-base', '--is-ancestor', ancestor, head], options);
  if (result.status > 1) throw new Error(result.stderr.trim());
  return result.status === 0;
}

function mergeBase(ref, tag, options) {
  if (isAncestor(ref, 'HEAD', options)) return { merged: false };

  const merge = run('git', [...mergeIdentity, 'merge', '--no-commit', '--no-ff', ref], options);
  if (merge.status !== 0) {
    const files = checked('git', ['diff', '--name-only', '--diff-filter=U', '-z'], options)
      .split('\0').filter(Boolean);
    if (!files.length) throw new Error(merge.stderr.trim() || merge.stdout.trim());
    git(['merge', '--abort'], options);
    return { conflicts: { tag, files } };
  }

  // A GITHUB_TOKEN cannot push changes to workflow files.
  git(['restore', '--source=HEAD', '--staged', '--worktree', '--', '.github/workflows'], options);
  git([...mergeIdentity, 'commit', '-m', 'Merge upstream Mesa ' + tag], options);
  return { merged: true };
}

function findRelease(tag) {
  const endpoint = 'repos/' + env.GITHUB_REPOSITORY + '/releases?per_page=100';
  const filter = '.[] | select(.tag_name == ' + JSON.stringify(tag) + ')';
  const result = gh(['api', endpoint, '--paginate', '--jq', filter]);
  return result ? JSON.parse(result) : null;
}

function sync(bundle) {
  const { tag_name: tag } = JSON.parse(gh(['api', 'repos/' + upstream + '/releases/latest']));
  const base = stableTag.exec(tag)?.[1];
  if (!base) throw new Error('Latest upstream release has an unexpected tag: ' + JSON.stringify(tag));
  const upstreamRef = 'refs/mesa/upstream-release';
  git(['fetch', '--no-tags', upstreamGit, '+refs/tags/' + tag + ':' + upstreamRef]);
  const result = mergeBase(upstreamRef, tag);
  if (result.conflicts) {
    output('conflicts', JSON.stringify(result.conflicts));
    console.log('Aborted the merge of ' + tag + ' due to conflicts.');
    return;
  }

  const tip = git(['rev-parse', 'HEAD']);
  const revision = edition(base, git(['tag', '--list', 'v' + base + '-light.*']).split('\n'));
  const previous = base + '-light.' + revision;
  let version = base + '-light.' + (revision + 1n);
  if (!result.merged && env.LIGHT_FORCE !== 'true') {
    // A publish interrupted after pushing the tag can resume on the next schedule.
    const pending = revision > 0n && git(['rev-parse', 'refs/tags/v' + previous + '^{commit}']) === tip;
    const release = pending ? findRelease('v' + previous) : null;
    if (!pending || (release && !release.draft)) {
      console.log('Already based on ' + tag + '. No build needed.');
      return;
    }
    version = previous;
  }

  if (readJson('app/src-tauri/tauri.conf.json').version !== base) {
    throw new Error('The merged Tauri config does not match upstream ' + tag);
  }
  git(['branch', '--force', 'light-build', tip]);
  git(['bundle', 'create', resolve(bundle), buildRef]);
  output('commit', tip);
  output('version', version);
  console.log('Prepared ' + version + ' at ' + tip);
}

function reportConflict() {
  const { tag, files } = JSON.parse(env.LIGHT_CONFLICTS);
  if (!stableTag.test(tag)) throw new Error('Invalid conflict tag');
  const path = 'repos/' + env.GITHUB_REPOSITORY + '/issues';
  const existing = gh(['api', path + '?state=open&per_page=100', '--paginate', '--jq',
    '.[] | select(.pull_request == null and .title == ' + JSON.stringify(issueTitle) + ') | .html_url']);
  if (existing) {
    console.log('Open conflict issue: ' + existing);
    return;
  }
  const paths = files.map(file => JSON.stringify(file).replaceAll('\x60', '\\u0060')).join('\n');
  const fence = '\x60'.repeat(3);
  const body = 'Merging [Mesa ' + tag + '](https://github.com/' + upstream + '/releases/tag/' + tag
    + ') into light conflicted in these files:\n\n' + fence + '\n' + paths + '\n' + fence;
  console.log(gh(['api', path, '--method', 'POST', '--input', '-', '--jq', '.html_url'],
    { input: JSON.stringify({ title: issueTitle, body }) }));
}

function readJson(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

function writeJson(path, value) {
  writeFileSync(path, JSON.stringify(value, null, 2) + '\n');
}

function versionBase(version) {
  const match = lightVersion.exec(version);
  if (!match) throw new Error('Invalid Light version');
  return match[1];
}

function releaseNotes(version, repository) {
  const tag = 'v' + versionBase(version);
  return 'Based on official Mesa ' + tag + '. [Read the upstream changes](https://github.com/' + upstream
    + '/releases/tag/' + tag + ').\n\nIncludes [seek, which lets AI agents find files through Mesa](https://github.com/'
    + repository + '/blob/v' + version + '/docs/seek.md).\n\nThe Windows installer is not code-signed.';
}

function generateConfig(path, version) {
  versionBase(version);
  const config = readJson('app/src-tauri/light.conf.json');
  if (!config.plugins.updater.pubkey || config.plugins.updater.pubkey === 'LIGHT_PUBKEY') {
    throw new Error('Set the Light updater public key in light.conf.json before building');
  }
  writeJson(path, { ...config, version, bundle: { ...config.bundle, createUpdaterArtifacts: true } });
}

function assetNames(dist, version) {
  const files = readdirSync(dist);
  const installers = files.filter(name => /^[a-zA-Z0-9._-]+-setup\.exe$/.test(name));
  const portable = 'Mesa_' + version + '_x64_portable.zip';
  if (installers.length !== 1 || !files.includes(portable)) {
    throw new Error('Expected one Windows installer and ' + portable);
  }
  return [installers[0], portable, 'latest.json'];
}

function writeManifest(dist, version, repository) {
  const notes = releaseNotes(version, repository);
  const [installer, , manifest] = assetNames(dist, version);
  const signature = readFileSync(join(dist, installer + '.sig'), 'utf8').trim();
  const trustedComment = Buffer.from(signature, 'base64').toString('utf8').split(/\r?\n/)
    .find(line => line.startsWith('trusted comment: '));
  if (!trustedComment?.split('\t').includes('version:' + version)) {
    throw new Error('The installer signature does not declare ' + version);
  }
  const update = {
    signature,
    url: 'https://github.com/' + repository + '/releases/download/v' + version + '/' + encodeURIComponent(installer),
  };
  writeJson(join(dist, manifest), {
    version,
    notes,
    pub_date: new Date().toISOString(),
    platforms: { 'windows-x86_64': update, 'windows-x86_64-nsis': update },
  });
}

function publish(bundle, dist, version, commit) {
  const notes = releaseNotes(version, env.GITHUB_REPOSITORY);
  const names = assetNames(dist, version);
  if (readJson(join(dist, 'latest.json')).version !== version) throw new Error('Unexpected updater manifest version');
  git(['fetch', '--no-tags', resolve(bundle), buildRef + ':refs/mesa/build']);
  const built = git(['rev-parse', 'refs/mesa/build^{commit}']);
  if (built !== commit) throw new Error('The bundled commit differs from the tested commit');

  const tag = 'v' + version;
  const tagRef = 'refs/tags/' + tag;
  const remoteTag = git(['ls-remote', '--refs', 'origin', tagRef]).split('\t')[0];
  if (remoteTag && remoteTag !== built) throw new Error('The remote tag points at a different commit');
  // A normal atomic push rejects a non-fast-forward or an existing different tag.
  git(['push', '--atomic', 'origin', built + ':' + lightRef, built + ':' + tagRef]);

  const repo = ['--repo', env.GITHUB_REPOSITORY];
  const release = findRelease(tag);
  if (release && !release.draft) {
    if (release.prerelease || names.some(name => !release.assets.some(asset => asset.name === name && asset.state === 'uploaded'))) {
      throw new Error('The published release is missing assets or is marked as a prerelease');
    }
    console.log('Release already published: ' + release.html_url);
    return;
  }
  if (!release) {
    gh(['release', 'create', tag, '--verify-tag', '--draft', '--title', 'Mesa ' + version, '--notes', notes, ...repo]);
  }
  gh(['release', 'upload', tag, ...names.map(name => resolve(dist, name)), '--clobber', ...repo]);
  console.log(gh(['release', 'edit', tag, '--verify-tag', '--draft=false', '--prerelease=false', '--latest', ...repo]));
}

async function selfTest() {
  const { default: assert } = await import('node:assert/strict');
  const { after, default: test } = await import('node:test');
  const parent = resolve('../tasks/tmp');
  mkdirSync(parent, { recursive: true });
  const fixture = mkdtempSync(join(parent, 'mesa-light-'));

  test('versions increment the highest Light edition for the same upstream base', () => {
    assert.equal(edition('0.1.3', ['v0.1.3-light.2', 'v0.1.3-light.10', 'v0.1.4-light.20']) + 1n, 11n);
    assert.equal(edition('0.1.5', ['v0.1.3-light.10']) + 1n, 1n);
  });

  test('the manifest includes both Windows keys and requires the exact signed version', () => {
    const dist = join(fixture, 'dist');
    mkdirSync(dist);
    const installer = 'Mesa_0.1.3-light.1_x64-setup.exe';
    const signature = Buffer.from('trusted comment: timestamp:1\tversion:0.1.3-light.1\n').toString('base64');
    writeFileSync(join(dist, installer), '');
    writeFileSync(join(dist, installer + '.sig'), signature);
    writeFileSync(join(dist, 'Mesa_0.1.3-light.1_x64_portable.zip'), '');
    writeManifest(dist, '0.1.3-light.1', 'VisuaZheer/mesa');
    const manifest = readJson(join(dist, 'latest.json'));
    assert.equal(manifest.version, '0.1.3-light.1');
    assert.ok(manifest.notes.includes('https://github.com/VisuaZheer/mesa/blob/v0.1.3-light.1/docs/seek.md'));
    assert.deepEqual(Object.keys(manifest.platforms), ['windows-x86_64', 'windows-x86_64-nsis']);
    const update = manifest.platforms['windows-x86_64'];
    assert.equal(update.signature, signature);
    assert.ok(update.url.endsWith('/v0.1.3-light.1/' + installer));
    assert.deepEqual(update, manifest.platforms['windows-x86_64-nsis']);
    writeFileSync(join(dist, installer + '.sig'), 'invalid version');
    assert.throws(() => writeManifest(dist, '0.1.3-light.1', 'VisuaZheer/mesa'), /does not declare/);
  });

  test('a temporary clone skips an existing base, aborts a conflict and preserves workflows in a clean merge', () => {
    const seed = join(fixture, 'seed');
    const clone = join(fixture, 'clone');
    const options = { cwd: seed };
    mkdirSync(join(seed, '.github/workflows'), { recursive: true });
    git(['init', '-b', 'main'], options);
    git(['config', 'user.name', 'Mesa Light Test'], options);
    git(['config', 'user.email', 'mesa-light-test'], options);
    writeFileSync(join(seed, 'shared.txt'), 'base\n');
    writeFileSync(join(seed, '.github/workflows/light.yml'), 'fork workflow\n');
    git(['add', '.'], options);
    git(['commit', '-m', 'base'], options);
    git(['tag', 'v1.0.0'], options);
    git(['checkout', '-b', 'light'], options);
    writeFileSync(join(seed, 'shared.txt'), 'fork\n');
    git(['commit', '-am', 'fork'], options);
    git(['checkout', 'main'], options);
    writeFileSync(join(seed, 'shared.txt'), 'upstream\n');
    git(['commit', '-am', 'upstream conflict'], options);
    git(['tag', 'v1.1.0'], options);
    git(['checkout', '-b', 'clean', 'v1.0.0'], options);
    writeFileSync(join(seed, '.github/workflows/light.yml'), 'changed workflow\n');
    writeFileSync(join(seed, '.github/workflows/added.yml'), 'added workflow\n');
    writeFileSync(join(seed, 'new.txt'), 'upstream addition\n');
    git(['add', '.'], options);
    git(['commit', '-m', 'upstream clean change'], options);
    git(['tag', 'v1.2.0'], options);

    git(['clone', '-b', 'light', seed, clone]);
    const testOptions = { cwd: clone };
    const before = git(['rev-parse', 'HEAD'], testOptions);
    assert.deepEqual(mergeBase('v1.0.0', 'v1.0.0', testOptions), { merged: false });
    assert.deepEqual(mergeBase('v1.1.0', 'v1.1.0', testOptions),
      { conflicts: { tag: 'v1.1.0', files: ['shared.txt'] } });
    assert.equal(git(['rev-parse', 'HEAD'], testOptions), before);
    assert.equal(git(['status', '--porcelain'], testOptions), '');
    assert.deepEqual(mergeBase('v1.2.0', 'v1.2.0', testOptions), { merged: true });
    assert.ok(isAncestor('v1.2.0', 'HEAD', testOptions));
    assert.equal(git(['diff', '--name-only', before, 'HEAD'], testOptions), 'new.txt');
    const bundle = join(fixture, 'source.bundle');
    git(['branch', 'light-build'], testOptions);
    git(['bundle', 'create', bundle, buildRef], testOptions);
    const bundleClone = join(fixture, 'bundle-clone');
    git(['clone', '-b', 'light-build', bundle, bundleClone]);
    assert.equal(git(['rev-parse', 'HEAD'], { cwd: bundleClone }), git(['rev-parse', 'HEAD'], testOptions));
  });

  after(() => rmSync(fixture, { recursive: true, force: true }));
}

const [command, path, dist] = process.argv.slice(2);
try {
  switch (command) {
    case 'sync': sync(path); break;
    case 'issue': reportConflict(); break;
    case 'config': generateConfig(path, env.LIGHT_VERSION); break;
    case 'manifest': writeManifest(path, env.LIGHT_VERSION, env.GITHUB_REPOSITORY); break;
    case 'publish': publish(path, dist, env.LIGHT_VERSION, env.LIGHT_COMMIT); break;
    case 'self-test': await selfTest(); break;
    default: throw new Error('Expected sync, issue, config, manifest, publish or self-test');
  }
} catch (error) {
  console.error('Mesa Light: ' + error.message);
  process.exitCode = 1;
}
