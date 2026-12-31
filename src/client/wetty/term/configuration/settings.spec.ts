import { expect } from 'chai';
import 'mocha';
import * as sinon from 'sinon';

import { defaultOptions, loadOptions } from '../load';
import { restoreOptions, setOptions } from './settings';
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
    if (value.fontSize === 0) throw new Error('fontSize cannot be less than 1');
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

describe('Saved options that make no sense', () => {
  let previous: PropertyDescriptor | undefined;
  const save = (options: string): void => {
    Object.defineProperty(globalThis, 'localStorage', { value: { options }, configurable: true });
  };

  beforeEach(() => {
    previous = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
    sinon.stub(console, 'error');
  });

  afterEach(() => {
    sinon.restore();
    if (previous === undefined) Reflect.deleteProperty(globalThis, 'localStorage');
    else Object.defineProperty(globalThis, 'localStorage', previous);
  });

  it('still open a terminal, with the defaults for what is missing', () => {
    for (const saved of ['null', '[]', '7', '{', '{}', '{"xterm":null}', '{"xterm":[]}']) {
      save(saved);
      const term = new FakeTerminal();
      restoreOptions(term);
      expect(term.applied, saved).to.deep.equal(defaultOptions.xterm);
      expect(loadOptions(), saved).to.deep.equal(defaultOptions);
    }
  });

  it('keep what can be used', () => {
    save('{"xterm":null,"wettyFitTerminal":false}');
    expect(loadOptions()).to.deep.equal({ ...defaultOptions, wettyFitTerminal: false });
  });

  it('give way to the defaults when the terminal refuses them', () => {
    save('{"xterm":{"fontSize":0},"wettyFitTerminal":true,"wettyVoid":0}');
    const term = new FakeTerminal();
    restoreOptions(term);
    expect(term.applied).to.deep.equal(defaultOptions.xterm);
  });
});
