import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { mountTooltip } from './Tooltip';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

describe('tooltip', () => {
  let clock: sinon.SinonFakeTimers;
  let dom: JSDOM;
  let unmount: () => void;

  beforeEach(() => {
    clock = sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    dom = new JSDOM('<button data-tip="Settings"><i></i></button><p></p>');
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    unmount = mountTooltip(document.body);
  });

  afterEach(() => {
    unmount();
    clock.restore();
    dom.window.close();
    for (const name of ['window', 'document']) Reflect.deleteProperty(globalThis, name);
  });

  const find = (selector: string): HTMLElement => {
    const node = document.querySelector<HTMLElement>(selector);
    if (node === null) throw new Error(`Missing ${selector}`);
    return node;
  };
  const point = async (selector: string, pointerType = 'mouse', type = 'pointerover'): Promise<void> => {
    const event = Object.assign(new dom.window.Event(type, { bubbles: true }), { pointerType });
    find(selector).dispatchEvent(event);
    clock.tick(350);
    await flush();
  };

  it('names what the pointer rests on, until it leaves', async () => {
    expect(find('.tooltip').hidden).to.equal(true);
    await point('i');
    expect(find('.tooltip').hidden).to.equal(false);
    expect(find('.tooltip').textContent).to.equal('Settings');
    expect(find('.tooltip').style.top).to.not.equal('');
    await point('p');
    expect(find('.tooltip').hidden).to.equal(true);
  });

  it('goes when the control is used, and does not come for a touch', async () => {
    await point('button');
    await point('button', 'mouse', 'pointerdown');
    expect(find('.tooltip').hidden).to.equal(true);
    await point('button', 'touch');
    expect(find('.tooltip').hidden).to.equal(true);
  });

  it('says nothing of a control that went before its turn', async () => {
    find('button').dispatchEvent(new dom.window.Event('pointerover', { bubbles: true }));
    find('button').remove();
    clock.tick(350);
    await flush();
    expect(find('.tooltip').hidden).to.equal(true);
  });
});
