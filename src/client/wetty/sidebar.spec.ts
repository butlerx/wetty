import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';

import { createSettingsBar, installResize } from './sidebar';

describe('sidebar', () => {
  let dom: JSDOM;
  let sidebar: HTMLElement;
  let settings: HTMLElement;

  beforeEach(() => {
    dom = new JSDOM('<aside id="sidebar"><div id="options"></div><button id="options-toggle"></button></aside>', {
      url: 'https://wetty.test/',
    });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    [sidebar, settings] = ['sidebar', 'options'].map((id) => {
      const node = document.getElementById(id);
      if (node === null) throw new Error(`Missing ${id}`);
      return node;
    });
  });

  afterEach(() => {
    dom.window.close();
    Reflect.deleteProperty(globalThis, 'window');
    Reflect.deleteProperty(globalThis, 'document');
  });

  const width = (): string => sidebar.style.getPropertyValue('--sidebar-width');
  const edges = (): HTMLElement[] => Array.from(sidebar.querySelectorAll<HTMLElement>('[role="separator"]'));

  it('is as wide as the visitor made it, within limits, on later visits too', () => {
    installResize(sidebar);
    const [edge] = edges();
    expect(width()).to.equal('320px');
    const press = (key: string): void => {
      edge.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true }));
    };
    press('ArrowRight');
    expect(width()).to.equal('336px');
    installResize(sidebar);
    expect(edges()[1].getAttribute('aria-valuenow')).to.equal('336');
    for (let step = 0; step < 40; step += 1) press('ArrowLeft');
    expect(width()).to.equal('200px');
    edge.dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true }));
    expect(width()).to.equal('320px');
  });

  it('opens the settings from its top when it has nothing else', async () => {
    document.getElementById('options-toggle')?.addEventListener('click', () => settings.classList.toggle('opened'));
    const bar = createSettingsBar(sidebar);
    const toggle = sidebar.querySelector<HTMLElement>('.sidebar-bar button');
    expect(toggle?.getAttribute('aria-label')).to.equal('Show sidebar');
    toggle?.click();
    // The label follows the settings however they were opened.
    await Promise.resolve();
    expect(settings.classList.contains('opened')).to.equal(true);
    expect(toggle?.getAttribute('aria-label')).to.equal('Hide sidebar');
    bar.dispose();
    expect(sidebar.querySelector('.sidebar-bar')).to.equal(null);
  });
});
