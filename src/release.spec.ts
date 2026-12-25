import 'mocha';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { expect } from 'chai';

const releaseRef = resolve('.mise/tasks/release/ref');

function git(cwd: string, ...args: string[]): string {
  const result = spawnSync('git', args, { cwd, encoding: 'utf8' });
  if (result.status !== 0) throw new Error(result.stderr);
  return result.stdout.trim();
}

describe('release source selection', () => {
  let dir: string;
  let checkout: string;
  let bin: string;
  let eventSha: string;
  let releaseSha: string;

  beforeEach(() => {
    dir = mkdtempSync(join(tmpdir(), 'wetty-release-'));
    const remote = join(dir, 'remote');
    mkdirSync(remote);
    git(remote, 'init', '--initial-branch=main');
    git(remote, 'config', 'user.name', 'WeTTY tests');
    git(remote, 'config', 'user.email', 'test@example.com');
    writeFileSync(join(remote, 'package.json'), JSON.stringify({ version: '5.1.0' }));
    git(remote, 'add', 'package.json');
    git(remote, '-c', 'commit.gpgsign=false', 'commit', '-m', 'Before the release');
    eventSha = git(remote, 'rev-parse', 'HEAD');
    writeFileSync(join(remote, 'package.json'), JSON.stringify({ version: '5.1.1' }));
    git(remote, 'add', 'package.json');
    git(remote, '-c', 'commit.gpgsign=false', 'commit', '-m', 'Release 5.1.1');
    releaseSha = git(remote, 'rev-parse', 'HEAD');
    git(remote, 'tag', 'v5.1.1');
    git(remote, 'tag', 'v5.1.2');
    checkout = join(dir, 'checkout');
    git(dir, 'clone', '--no-tags', remote, checkout);
    git(checkout, 'checkout', '--detach', eventSha);
    bin = join(dir, 'bin');
    mkdirSync(bin);
    writeFileSync(
      join(bin, 'gh'),
      `#!/bin/sh\nprintf "%s\\t%s\\n" "\${MOCK_RELEASE_TAG:-$usage_tag}" "\${MOCK_RELEASE_DRAFT:-false}"\nexit "\${MOCK_RELEASE_STATUS:-0}"\n`,
      { mode: 0o755 },
    );
  });

  afterEach(() => {
    rmSync(dir, { recursive: true, force: true });
  });

  function select(tag: string, env: Record<string, string> = {}) {
    return spawnSync('bash', [releaseRef], {
      cwd: checkout,
      encoding: 'utf8',
      env: {
        ...process.env,
        PATH: `${bin}:${process.env.PATH ?? ''}`,
        GITHUB_REPOSITORY: 'butlerx/wetty',
        usage_tag: tag,
        ...env,
      },
    });
  }

  it('resolves the released commit when the triggering checkout still has the old version', () => {
    const result = select('v5.1.1');
    expect(result.status, result.stderr).to.equal(0);
    expect(result.stdout).to.equal(`tag_name=v5.1.1\nsha=${releaseSha}\n`);
    expect(releaseSha).not.to.equal(eventSha);
    expect(git(checkout, 'rev-parse', 'HEAD')).to.equal(eventSha);
    const rootPackage = JSON.parse(readFileSync(join(checkout, 'package.json'), 'utf8')) as { version: string };
    expect(rootPackage.version).to.equal('5.1.0');
  });

  it('peels an annotated release tag to its commit', () => {
    const remote = join(dir, 'remote');
    git(remote, 'tag', '--delete', 'v5.1.1');
    git(remote, '-c', 'tag.gpgsign=false', 'tag', '--annotate', 'v5.1.1', '--message', 'Release 5.1.1');
    const result = select('v5.1.1');
    expect(result.status, result.stderr).to.equal(0);
    expect(result.stdout).to.equal(`tag_name=v5.1.1\nsha=${releaseSha}\n`);
  });

  it('refuses a tag whose package version does not match', () => {
    const result = select('v5.1.2');
    expect(result.status).not.to.equal(0);
    expect(result.stderr).to.include('does not match');
    expect(result.stdout).to.equal('');
  });

  it('refuses a missing git tag', () => {
    const result = select('v5.1.3');
    expect(result.status).not.to.equal(0);
    expect(result.stdout).to.equal('');
  });

  it('refuses a tag without a published GitHub release', () => {
    const result = select('v5.1.1', { MOCK_RELEASE_STATUS: '1' });
    expect(result.status).not.to.equal(0);
    expect(result.stdout).to.equal('');
  });

  it('refuses a draft GitHub release', () => {
    const result = select('v5.1.1', { MOCK_RELEASE_DRAFT: 'true' });
    expect(result.status).not.to.equal(0);
    expect(result.stderr).to.include('published GitHub release');
    expect(result.stdout).to.equal('');
  });

  it('refuses a GitHub release whose returned tag does not match', () => {
    const result = select('v5.1.1', { MOCK_RELEASE_TAG: 'v5.1.2' });
    expect(result.status).not.to.equal(0);
    expect(result.stderr).to.include('published GitHub release');
    expect(result.stdout).to.equal('');
  });

  it('refuses branch names and malformed release tags', () => {
    for (const tag of ['main', 'refs/tags/v5.1.1', 'v5.1.1\nsha=unexpected', 'v5.1.1;echo unsafe']) {
      const result = select(tag);
      expect(result.status, tag).not.to.equal(0);
      expect(result.stderr).to.include('release tag');
      expect(result.stdout, tag).to.equal('');
    }
  });

  it('passes the resolved release SHA to publishing and reusable artifact builds', () => {
    const workflow = readFileSync('.github/workflows/release.yml', 'utf8');
    expect(workflow.match(/ref: \$\{\{ needs\.release-ref\.outputs\.sha \}\}/g)).to.have.length(3);
    expect(readFileSync('.github/workflows/addon.workflow.yml', 'utf8')).to.match(/ref: \$\{\{ inputs\.ref \}\}/);
    const docker = readFileSync('.github/workflows/docker.workflow.yml', 'utf8');
    expect(docker.match(/ref: \$\{\{ inputs\.ref \}\}/g)).to.have.length(2);
    expect(docker.match(/context: git/g)).to.have.length(2);
  });

  it('allows dispatch through skipped Release Please but blocks failed release sources and addons', () => {
    const workflow = readFileSync('.github/workflows/release.yml', 'utf8');
    expect(workflow).to.include("github.event_name == 'workflow_dispatch'");
    expect(workflow).to.include("github.ref == 'refs/heads/main'");
    expect(workflow.match(/!cancelled\(\) && needs\.release-ref\.result == 'success'/g)).to.have.length(3);
    expect(workflow).to.include("needs.addon.result == 'success'");
  });
});
