import { expect } from 'chai';
import 'mocha';
import * as sinon from 'sinon';

import { setOptions } from './settings';
import type { Terminal } from '@xterm/xterm';

/** Refuses a size among its options, as xterm.js does. */
class FakeTerminal {
  cols = 80;
  rows = 24;
  applied: object = {};
  readonly resize = sinon.spy();

  get options(): Terminal['options'] {
    return this.applied;
  }

  set options(value: Terminal['options']) {
    if ('cols' in value || 'rows' in value) throw new Error('Option "cols" can only be set in the constructor');
    this.applied = value;
  }
}

describe('A saved terminal size', () => {
  it('leaves the other options in effect, and the size to a page that fits its terminal', () => {
    const term = new FakeTerminal();
    setOptions(term, { xterm: { cols: 100, rows: 40, fontSize: 18 }, wettyFitTerminal: true, wettyVoid: 0 });
    expect(term.applied).to.deep.equal({ fontSize: 18 });
    expect(term.resize.called).to.equal(false);
  });

  it('is used when the terminal has a fixed size, and what is missing stays as it is', () => {
    const term = new FakeTerminal();
    setOptions(term, { xterm: { cols: 100, fontSize: 14 }, wettyFitTerminal: false, wettyVoid: 0 });
    expect(term.resize.args).to.deep.equal([[100, 24]]);
  });
});
