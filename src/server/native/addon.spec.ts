import 'mocha';
import { readdirSync, readFileSync } from 'node:fs';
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

  it('matches a package in npm/ for every platform it names', () => {
    const published = readdirSync(resolve('npm')).map(
      (dir) => (JSON.parse(readFileSync(resolve('npm', dir, 'package.json'), 'utf8')) as { name: string }).name,
    );
    const named = [
      platformPackage('darwin', 'arm64', glibc),
      platformPackage('darwin', 'x64', glibc),
      ...['x64', 'arm64', 'arm'].flatMap((arch) => [
        platformPackage('linux', arch, glibc),
        platformPackage('linux', arch, musl),
      ]),
    ];
    const byName = (a: string, b: string) => a.localeCompare(b);
    expect([...named].sort(byName)).to.deep.equal([...published].sort(byName));
  });
});
