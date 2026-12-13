import { readFileSync } from 'node:fs';
import { expect } from 'chai';
import 'mocha';

import { clientToServerPayloads, serverToClientPayloads } from './fixtures/socket-events';
import type { ServerToClientEvents } from './socket-events';

describe('Socket.IO protocol compatibility', () => {
  it('locks the client-to-server event names and representative payloads', () => {
    expect(Object.keys(clientToServerPayloads)).to.deep.equal(['input', 'resize', 'commit']);
    expect(clientToServerPayloads).to.deep.equal({
      input: ['whoami', true],
      resize: [{ cols: 80, rows: 24 }],
      commit: [262144],
    });
  });

  it('locks the server-to-client event names and representative payloads', () => {
    expect(Object.keys(serverToClientPayloads)).to.deep.equal(['data', 'login', 'logout', 'error']);
    expect(serverToClientPayloads).to.deep.equal({
      data: ['terminal output'],
      login: [],
      logout: [],
      error: ['Terminal session failed'],
    });

    const nullableError: Parameters<ServerToClientEvents['error']> = [null];
    expect(nullableError).to.deep.equal([null]);
  });

  it('matches the JSON contract the Rust server is tested against', () => {
    const contract: unknown = JSON.parse(readFileSync(new URL('fixtures/socket-events.json', import.meta.url), 'utf8'));
    expect(contract).to.deep.equal({
      clientToServer: clientToServerPayloads,
      serverToClient: serverToClientPayloads,
    });
  });
});
