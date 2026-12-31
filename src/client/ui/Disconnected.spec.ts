import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { disconnected } from '../state/page';
import { mountDisconnected } from './Disconnected';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

describe('disconnected card', () => {
  it('says why the terminal is gone, and offers another, only while it is gone', async () => {
    const dom = new JSDOM('<div class="page"></div>');
    global.document = dom.window.document;
    const page = document.querySelector<HTMLElement>('.page');
    if (page === null) throw new Error('Missing page');
    const reload = sinon.spy();
    const unmount = mountDisconnected(page, reload);
    try {
      expect(page.querySelector('#overlay')).to.equal(null);
      disconnected.value = 'Host unreachable';
      await flush();
      expect(page.querySelector('[role="alert"]')?.textContent).to.equal('Host unreachable');
      page.querySelector('button')?.click();
      expect(reload.calledOnce).to.equal(true);
      disconnected.value = undefined;
      await flush();
      expect(page.querySelector('#overlay')).to.equal(null);
    } finally {
      unmount();
      dom.window.close();
      Reflect.deleteProperty(globalThis, 'document');
    }
  });
});
