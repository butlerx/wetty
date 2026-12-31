import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { panel, plainTerminal, resetPage, terminalInUse, visitor } from '../state/page';
import { settingsTarget } from '../state/settings';
import { mountControls } from './Controls';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

describe('controls', () => {
  let dom: JSDOM;
  let sidebar: HTMLElement;
  let unmount: () => void;

  beforeEach(async () => {
    dom = new JSDOM('<aside id="sidebar"></aside>', { url: 'https://wetty.test/' });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    global.localStorage = dom.window.localStorage;
    const node = document.getElementById('sidebar');
    if (node === null) throw new Error('Missing sidebar');
    sidebar = node;
    settingsTarget.value = { apply: () => true };
    unmount = mountControls(sidebar);
    await flush();
  });

  afterEach(() => {
    resetPage();
    settingsTarget.value = undefined;
    unmount();
    dom.window.close();
    for (const name of ['window', 'document', 'localStorage']) Reflect.deleteProperty(globalThis, name);
  });

  const width = (): string => sidebar.style.getPropertyValue('--sidebar-width');
  const find = (selector: string): HTMLElement => {
    const node = sidebar.querySelector<HTMLElement>(selector);
    if (node === null) throw new Error(`Missing ${selector}`);
    return node;
  };
  const click = async (selector: string): Promise<void> => {
    find(selector).click();
    await flush();
  };

  it('is as wide as the visitor made it, within limits, on later visits too', async () => {
    const edge = find('[role="separator"]');
    expect(width()).to.equal('320px');
    const press = (key: string): void => {
      edge.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true }));
    };
    press('ArrowRight');
    await flush();
    expect(width()).to.equal('336px');
    unmount();
    unmount = mountControls(sidebar);
    expect(find('[role="separator"]').getAttribute('aria-valuenow')).to.equal('336');
  });

  it('narrows no further than its limit, and a double click undoes that', async () => {
    const edge = find('[role="separator"]');
    for (let step = 0; step < 40; step += 1) {
      edge.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }));
    }
    await flush();
    expect(width()).to.equal('200px');
    edge.dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true }));
    await flush();
    expect(width()).to.equal('320px');
  });

  it('opens the settings from its top when it has nothing else', async () => {
    expect(sidebar.querySelectorAll('.sidebar-bar')).to.have.length(1);
    plainTerminal.value = true;
    await flush();
    await click('[aria-label="Show sidebar"]');
    expect(panel.value).to.equal('settings');
    expect(find('#options').className).to.equal('opened');
    await click('[aria-label="Hide sidebar"]');
    expect(find('#options').children).to.have.length(0);
  });

  it('shows the settings or the keys, never both', async () => {
    await click('#options-toggle');
    await click('#keyboard-toggle');
    expect(find('#options').className).to.equal('');
    expect(find('.onscreen-buttons').classList.contains('active')).to.equal(true);
    await click('#keyboard-toggle');
    expect(find('.onscreen-buttons').classList.contains('active')).to.equal(false);
  });

  it('offers no settings without a terminal to try them', async () => {
    settingsTarget.value = undefined;
    await flush();
    expect(find('#options-toggle').hasAttribute('disabled')).to.equal(true);
  });

  it('sends the terminal what each key stands for', async () => {
    const terminal = { focus: sinon.spy(), input: sinon.spy() };
    terminalInUse.value = terminal;
    for (const key of sidebar.querySelectorAll<HTMLElement>('.onscreen-buttons button:not(#onscreen-ctrl)')) {
      key.click();
    }
    expect(terminal.input.args.map(([data]) => data as string)).to.deep.equal([
      '\x1B',
      '\x09',
      '\x1B[D',
      '\x1B[A',
      '\x1B[C',
      '\x1B[B',
    ]);
    expect(terminal.focus.callCount).to.equal(6);
    await click('#onscreen-ctrl');
    expect(find('#onscreen-ctrl').className).to.equal('active');
    document.dispatchEvent(new dom.window.KeyboardEvent('keyup', { key: 'c' }));
    await flush();
    expect(terminal.input.lastCall.args).to.deep.equal(['\x03', false]);
    expect(find('#onscreen-ctrl').className).to.equal('');
  });

  it('lets a visitor who signed in sign out', async () => {
    expect(sidebar.querySelector('[aria-label^="Sign out"]')).to.equal(null);
    const signOut = sinon.spy();
    visitor.value = { name: 'alice', signOut };
    await flush();
    await click('[aria-label="Sign out alice"]');
    expect(signOut.calledOnce).to.equal(true);
  });
});
