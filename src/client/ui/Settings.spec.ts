import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { panel, togglePanel } from '../state/page';
import { settingsTarget } from '../state/settings';
import { mountControls } from './Controls';
import type { Options } from '../wetty/term/options';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

describe('settings panel', () => {
  let dom: JSDOM;
  let unmount: () => void;
  let apply: sinon.SinonStub<[Options], boolean>;

  beforeEach(async () => {
    dom = new JSDOM('<aside id="sidebar"></aside>', { url: 'https://wetty.test/' });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    global.localStorage = dom.window.localStorage;
    apply = sinon.stub<[Options], boolean>().returns(true);
    settingsTarget.value = { apply };
    const sidebar = document.getElementById('sidebar');
    if (sidebar === null) throw new Error('Missing sidebar');
    unmount = mountControls(sidebar);
    togglePanel('settings');
    await flush();
  });

  afterEach(() => {
    panel.value = undefined;
    settingsTarget.value = undefined;
    unmount();
    dom.window.close();
    for (const name of ['window', 'document', 'localStorage']) Reflect.deleteProperty(globalThis, name);
  });

  function field(name: string): HTMLInputElement {
    const input = document.querySelector<HTMLInputElement>(`[aria-label="${name}"]`);
    if (input === null) throw new Error(`Missing ${name}`);
    return input;
  }

  async function type(name: string, value: string): Promise<void> {
    field(name).value = value;
    field(name).dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    await flush();
  }

  it('uses each change at once, leaving the text as it was typed', async () => {
    await type('Font Size', '2');
    await type('Font Size', '22');
    expect(apply.args.map(([options]) => options.xterm.fontSize)).to.deep.equal([4, 22]);
    await type('Font Size', '');
    expect(field('Font Size').value).to.equal('');

    field('Fit Terminal').click();
    await flush();
    expect(apply.lastCall.args[0].wettyFitTerminal).to.equal(false);
  });

  it('waits for JSON to be finished', async () => {
    await type('Word Separator', '"unfinished');
    expect(apply.called).to.equal(false);
    await type('Word Separator', '"-"');
    expect(apply.lastCall.args[0].xterm.wordSeparator).to.equal('-');
  });

  it('shows that the terminal refused a setting, until it takes one', async () => {
    apply.returns(false);
    await type('Line Height', '0');
    expect(document.querySelector('#options .refused')).not.to.equal(null);
    apply.returns(true);
    await type('Line Height', '1');
    expect(document.querySelector('#options .refused')).to.equal(null);
  });

  it('shows what was saved each time it opens', async () => {
    localStorage.options = JSON.stringify({ wettyFitTerminal: true, wettyVoid: 0, xterm: { fontSize: 31 } });
    togglePanel('settings');
    await flush();
    expect(document.querySelector('#options')?.children).to.have.length(0);
    togglePanel('settings');
    await flush();
    expect(field('Font Size').value).to.equal('31');
  });

  it('closes when its terminal goes, but not while another pane takes over', async () => {
    const other = { apply };
    settingsTarget.value = undefined;
    settingsTarget.value = other;
    await flush();
    expect(panel.value).to.equal('settings');
    settingsTarget.value = undefined;
    await flush();
    expect(panel.value).to.equal(undefined);
    expect(document.querySelector('#options')?.children).to.have.length(0);
  });

  it('opens only with a terminal to try the settings, and closes without one', () => {
    settingsTarget.value = undefined;
    togglePanel('settings');
    expect(panel.value).to.equal(undefined);
    togglePanel('settings');
    expect(panel.value).to.equal(undefined);
  });
});
