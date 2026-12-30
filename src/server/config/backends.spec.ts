import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect } from 'chai';
import 'mocha';

import { loadConfigFile, mergeCliConf } from './resolve.js';

/** Account/socket mappings are operator configuration, not browser input. */
describe('backend and authentication configuration', () => {
  it('requires PAM by default with nested authentication and Rex settings', async () => {
    const config = await loadConfigFile();
    expect(config.server.auth?.mode).to.equal('pam');
    expect(config.server.auth?.pamService).to.equal('wetty');
    expect(config.server.auth?.allowInsecure).to.equal(false);
    expect(config.server.auth?.allowSharedCommand).to.equal(false);
    expect(config.server.auth?.trustedProxies).to.deep.equal([]);
    expect(config.server.rex?.userSockets).to.equal(undefined);
    expect(config.server).not.to.have.property('authMode');
    expect(config.server).not.to.have.property('rexUserSockets');
  });

  it('retains and clones nested account mappings and proxy lists while merging CLI settings', async () => {
    const config = await loadConfigFile();
    config.server.rex = {
      userSockets: { alice: '/run/user/1001/rex/server.sock', bob: '/run/user/1002/rex/server.sock' },
    };
    config.server.auth = { ...config.server.auth, trustedProxies: ['127.0.0.1'] };
    const merged = mergeCliConf({ _: [], $0: 'wetty', backend: 'rex', 'auth-mode': 'proxy' }, config);
    expect(merged.server.backend).to.equal('rex');
    expect(merged.server.auth?.mode).to.equal('proxy');
    expect(merged.server.rex?.userSockets).to.deep.equal(config.server.rex.userSockets);
    expect(merged.server.rex?.userSockets).not.to.equal(config.server.rex.userSockets);
    expect(merged.server.auth?.trustedProxies).not.to.equal(config.server.auth.trustedProxies);
    if (merged.server.rex?.userSockets !== undefined) merged.server.rex.userSockets.alice = '/changed';
    merged.server.auth?.trustedProxies?.push('192.0.2.1');
    expect(config.server.rex.userSockets?.alice).to.equal('/run/user/1001/rex/server.sock');
    expect(config.server.auth.trustedProxies).to.deep.equal(['127.0.0.1']);
  });

  it('overrides only specified nested fields, including an explicit false exception', async () => {
    const config = await loadConfigFile();
    config.server.auth = { mode: 'pam', pamService: 'custom', sessionTimeout: 120, allowInsecure: true };
    config.server.rex = { ownershipFile: '/private/owners', userSockets: { alice: '/alice.sock' } };
    const merged = mergeCliConf(
      {
        _: [],
        $0: 'wetty',
        'allow-insecure-auth': false,
        'allow-shared-command': true,
        'rex-ownership-file': '/other/owners',
      },
      config,
    );
    expect(merged.server.auth).to.deep.equal({
      ...config.server.auth,
      allowInsecure: false,
      allowSharedCommand: true,
      trustedProxies: undefined,
    });
    expect(merged.server.rex).to.deep.equal({ ...config.server.rex, ownershipFile: '/other/owners' });
    expect(config.server.auth.allowInsecure).to.equal(true);
  });

  it('merges partial nested JSON settings with defaults without sharing mutable state', async () => {
    const directory = await mkdtemp(join(tmpdir(), 'wetty-nested-config-'));
    try {
      const path = join(directory, 'config.json5');
      await writeFile(
        path,
        JSON.stringify({ server: { auth: { pamService: 'custom' }, rex: { userSockets: { alice: '/alice.sock' } } } }),
      );
      const first = await loadConfigFile(path);
      expect(first.server.auth?.mode).to.equal('pam');
      expect(first.server.auth?.pamService).to.equal('custom');
      expect(first.server.auth?.allowInsecure).to.equal(false);
      first.server.auth?.trustedProxies?.push('192.0.2.1');
      if (first.server.rex?.userSockets !== undefined) first.server.rex.userSockets.alice = '/changed';
      const second = await loadConfigFile(path);
      expect(second.server.auth?.trustedProxies).to.deep.equal([]);
      expect(second.server.rex?.userSockets).to.deep.equal({ alice: '/alice.sock' });
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });
});
