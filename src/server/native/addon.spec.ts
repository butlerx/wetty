import 'mocha';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect } from 'chai';
import { platformPackage } from './addon.js';

const glibc = () => false;
const musl = () => true;

describe('platformPackage', () => {
  it('names the macOS packages by architecture', () => {
    expect(platformPackage('darwin', 'arm64', glibc)).to.equal('@wettyoss/wetty-darwin-arm64');
    expect(platformPackage('darwin', 'x64', glibc)).to.equal('@wettyoss/wetty-darwin-x64');
  });

  it('names the Linux packages by architecture and libc', () => {
    expect(platformPackage('linux', 'x64', glibc)).to.equal('@wettyoss/wetty-linux-x64-gnu');
    expect(platformPackage('linux', 'arm64', musl)).to.equal('@wettyoss/wetty-linux-arm64-musl');
    expect(platformPackage('linux', 'arm', glibc)).to.equal('@wettyoss/wetty-linux-arm-gnueabihf');
    expect(platformPackage('linux', 'arm', musl)).to.equal('@wettyoss/wetty-linux-arm-musleabihf');
  });

  it('names the BSD packages by architecture', () => {
    expect(platformPackage('freebsd', 'x64', glibc)).to.equal('@wettyoss/wetty-freebsd-x64');
    expect(platformPackage('netbsd', 'x64', glibc)).to.equal('@wettyoss/wetty-netbsd-x64');
  });

  it('names a package for every platform the release builds', () => {
    // The addon workflow's matrix is the list of published platforms.
    const workflow = readFileSync(resolve('.github/workflows/addon.workflow.yml'), 'utf8');
    const built = [...workflow.matchAll(/^\s*- platform: (\S+)$/gm)].map(
      ([, platform]) => `@wettyoss/wetty-${platform}`,
    );
    const named = [
      platformPackage('darwin', 'arm64', glibc),
      platformPackage('darwin', 'x64', glibc),
      platformPackage('freebsd', 'x64', glibc),
      platformPackage('netbsd', 'x64', glibc),
      ...['x64', 'arm64', 'arm'].flatMap((arch) => [
        platformPackage('linux', arch, glibc),
        platformPackage('linux', arch, musl),
      ]),
    ];
    const byName = (a: string, b: string) => a.localeCompare(b);
    expect(built).to.have.length(10);
    expect([...named].sort(byName)).to.deep.equal([...built].sort(byName));
  });
});
