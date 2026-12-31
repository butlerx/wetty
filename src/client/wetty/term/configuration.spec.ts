import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { settingsTarget } from '../../state/settings';
import { configureTerm } from './configuration';
import type { Term } from './index';
import type { Options } from './options';

function createTermHarness() {
  return {
    attachCustomKeyEventHandler: sinon.spy(),
    getSelection: () => 'selected',
    hasSelection: () => true,
    options: {} as Options['xterm'],
    resize: sinon.spy(),
    resizeTerm: sinon.spy(),
  };
}

const saved = (fontSize: number): Options => ({ wettyFitTerminal: true, wettyVoid: 0, xterm: { fontSize } });

describe('terminal configuration lifecycle', () => {
  let dom: JSDOM;

  beforeEach(() => {
    dom = new JSDOM('<div id="options"><input /></div><div id="terminal"></div>', { url: 'https://wetty.example/' });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    global.localStorage = dom.window.localStorage;
  });

  afterEach(() => {
    sinon.restore();
    settingsTarget.value = undefined;
    dom.window.close();
    for (const name of ['window', 'document', 'localStorage']) Reflect.deleteProperty(globalThis, name);
  });

  it('starts from the saved settings, then uses, keeps and announces new ones', () => {
    localStorage.options = JSON.stringify(saved(18));
    const term = createTermHarness();
    const dispose = configureTerm(term as unknown as Term);
    expect(term.options.fontSize).to.equal(18);
    const announced = sinon.spy();
    window.addEventListener('wetty:options', announced);

    expect(settingsTarget.value?.apply(saved(22))).to.equal(true);

    expect(term.options.fontSize).to.equal(22);
    expect(term.resizeTerm.calledOnce).to.equal(true);
    expect(localStorage.options).to.equal(JSON.stringify(saved(22), null, 2));
    expect(announced.calledOnce).to.equal(true);
    dispose();
  });

  it("sets the terminal's size when it isn't fitted to the page", () => {
    const term = createTermHarness();
    const dispose = configureTerm(term as unknown as Term);
    settingsTarget.value?.apply({ wettyFitTerminal: false, wettyVoid: 0, xterm: { fontSize: 14, cols: 80, rows: 24 } });
    expect(term.resize.calledOnceWith(80, 24)).to.equal(true);
    dispose();
  });

  it('keeps nothing that the terminal refuses', () => {
    const term = createTermHarness();
    Object.defineProperty(term, 'options', {
      set: (options: Options['xterm']) => {
        if (options.fontSize === 22) throw new Error('Unsupported option');
      },
    });
    const dispose = configureTerm(term as unknown as Term);
    const consoleError = sinon.stub(console, 'error');

    expect(settingsTarget.value?.apply(saved(22))).to.equal(false);
    expect(consoleError.calledOnce).to.equal(true);
    expect(localStorage.options).to.equal(undefined);

    expect(settingsTarget.value?.apply(saved(23))).to.equal(true);
    expect(localStorage.options).to.equal(JSON.stringify(saved(23), null, 2));
    dispose();
  });

  it('gives the settings to the replacement terminal only', () => {
    const [first, replacement] = [createTermHarness(), createTermHarness()];
    const disposeFirst = configureTerm(first as unknown as Term);
    const disposeReplacement = configureTerm(replacement as unknown as Term);
    disposeFirst();
    settingsTarget.value?.apply(saved(22));
    expect(first.options.fontSize).to.equal(14);
    expect(replacement.options.fontSize).to.equal(22);
    disposeReplacement();
    expect(settingsTarget.value).to.equal(undefined);
  });

  it('copies a selection when the mouse is released, except in the settings', () => {
    const writeText = sinon.stub().resolves();
    sinon.stub(globalThis, 'navigator').value({ clipboard: { writeText } });
    const dispose = configureTerm(createTermHarness() as unknown as Term);
    const release = (selector: string): void => {
      document.querySelector(selector)?.dispatchEvent(new dom.window.MouseEvent('mouseup', { bubbles: true }));
    };
    release('input');
    expect(writeText.called).to.equal(false);
    release('#terminal');
    expect(writeText.calledOnceWith('selected')).to.equal(true);
    dispose();
    release('#terminal');
    expect(writeText.calledOnce).to.equal(true);
  });
});
