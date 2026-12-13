import { readFileSync } from 'node:fs';
import { expect } from 'chai';
import 'mocha';

import { type ClientControl, inputBytes, parseServerControl, type ServerControl } from './messages';

interface Contract {
  clientToServer: { input: string[]; control: ClientControl[] };
  serverToClient: { data: string[]; control: ServerControl[] };
}

const contract = JSON.parse(readFileSync(new URL('fixtures/messages.json', import.meta.url), 'utf8')) as Contract;

describe('terminal wire protocol', () => {
  it('sends the control messages the Rust server is tested against', () => {
    const resize: ClientControl = { type: 'resize', cols: 80, rows: 24 };
    const commit: ClientControl = { type: 'commit', size: 262144 };
    expect(contract.clientToServer.control).to.deep.equal([resize, commit]);
  });

  it('understands every control message the server sends', () => {
    for (const control of contract.serverToClient.control) {
      expect(parseServerControl(JSON.stringify(control))).to.deep.equal(control);
    }
  });

  it('ignores control messages it does not know', () => {
    for (const json of ['nope', '{}', 'null', '{"type":"exec"}', '[]']) {
      expect(parseServerControl(json)).to.equal(undefined);
    }
  });

  it('encodes typed input as UTF-8 and binary input byte for byte', () => {
    expect([...inputBytes(contract.clientToServer.input[0] ?? '')]).to.deep.equal([
      ...new TextEncoder().encode('whoami\r'),
    ]);
    expect([...inputBytes('é')]).to.deep.equal([0xc3, 0xa9]);
    expect([...inputBytes('\x1b\xff', true)]).to.deep.equal([0x1b, 0xff]);
  });
});
