import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { terminalInUse } from '../../state/page';
import { ctrlArmed, listenForCtrl, pressKey, resetControls, toggleCtrl } from './controls';

const createTerminal = () => ({ focus: sinon.spy(), input: sinon.spy() });

describe('terminal controls lifecycle', () => {
  let clock: sinon.SinonFakeTimers;
  let dom: JSDOM;
  let stop: () => void;
  let terminal: ReturnType<typeof createTerminal>;

  beforeEach(() => {
    clock = sinon.useFakeTimers();
    dom = new JSDOM('<div id="options"><input /></div>');
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    terminal = createTerminal();
    terminalInUse.value = terminal;
    stop = listenForCtrl();
  });

  afterEach(() => {
    stop();
    terminalInUse.value = undefined;
    clock.restore();
    dom.window.close();
    Reflect.deleteProperty(globalThis, 'window');
    Reflect.deleteProperty(globalThis, 'document');
  });

  function release(key: string, target: Node = document): void {
    target.dispatchEvent(new dom.window.KeyboardEvent('keyup', { key, bubbles: true }));
  }

  it('turns one key into its control character, and takes back the key itself', () => {
    toggleCtrl();
    expect(terminal.focus.calledOnce).to.equal(true);
    release('a');
    release('b');
    clock.tick(100);
    expect(terminal.input.args).to.deep.equal([
      ['\x01', false],
      ['\x7F', true],
    ]);
  });

  it('is let go by any other key, on screen or not', () => {
    toggleCtrl();
    release('Shift');
    expect(ctrlArmed.value).to.equal(false);
    toggleCtrl();
    pressKey('\x1B');
    expect(ctrlArmed.value).to.equal(false);
    expect(terminal.input.args).to.deep.equal([['\x1B', false]]);
  });

  it('leaves a latched Ctrl alone while the visitor types in the settings', () => {
    toggleCtrl();
    const field = document.querySelector('input');
    if (field === null) throw new Error('Missing field');
    release('a', field);
    expect(terminal.input.called).to.equal(false);
    expect(ctrlArmed.value).to.equal(true);
  });

  it('clears latched Ctrl state and delayed input during disposal', () => {
    toggleCtrl();
    release('a');
    toggleCtrl();
    resetControls();
    clock.tick(100);
    expect(terminal.input.args).to.deep.equal([['\x01', false]]);

    const replacement = createTerminal();
    terminalInUse.value = replacement;
    release('b');
    expect(replacement.input.called).to.equal(false);
  });

  it('takes nothing back from a terminal that replaced the one it typed in', () => {
    toggleCtrl();
    release('a');
    const replacement = createTerminal();
    terminalInUse.value = replacement;
    clock.tick(100);
    expect(replacement.input.called).to.equal(false);
    expect(terminal.input.calledOnce).to.equal(true);
  });
});
