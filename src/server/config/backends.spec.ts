import { expect } from 'chai';
import 'mocha';
import { loadConfigFile, mergeCliConf } from './resolve.js';

/** Account/socket mappings are operator configuration, not browser input. */
describe('backend and authentication configuration', () => {
  it('requires PAM by default without silently choosing proxy or anonymous authentication', async () => {
    const config = await loadConfigFile();
    expect(config.server.authMode).to.equal('pam');
    expect(config.server.pamService).to.equal('wetty');
    expect(config.server.allowInsecureAuth).to.equal(false);
    expect(config.server.trustedProxies).to.deep.equal([]);
    expect(config.server.rexUserSockets).to.equal(undefined);
  });

  it('retains and clones operator account/socket mappings while merging CLI configuration', async () => {
    const config = await loadConfigFile();
    config.server.rexUserSockets = { alice: '/run/user/1001/rex/server.sock', bob: '/run/user/1002/rex/server.sock' };
    const merged = mergeCliConf({ _: [], $0: 'wetty', backend: 'rex', 'auth-mode': 'proxy' }, config);
    expect(merged.server.backend).to.equal('rex');
    expect(merged.server.authMode).to.equal('proxy');
    expect(merged.server.rexUserSockets).to.deep.equal(config.server.rexUserSockets);
    expect(merged.server.rexUserSockets).not.to.equal(config.server.rexUserSockets);
    if (merged.server.rexUserSockets !== undefined) merged.server.rexUserSockets.alice = '/changed';
    expect(config.server.rexUserSockets.alice).to.equal('/run/user/1001/rex/server.sock');
  });
});
