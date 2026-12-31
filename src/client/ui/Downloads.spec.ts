import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { downloads, offerDownload } from '../state/downloads';
import { FileDownloader } from '../wetty/download';
import { mountDownloads } from './Downloads';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

describe('downloads', () => {
  let clock: sinon.SinonFakeTimers;
  let dom: JSDOM;
  let unmount: () => void;

  beforeEach(() => {
    clock = sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    dom = new JSDOM('');
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    unmount = mountDownloads(document.body);
  });

  afterEach(() => {
    unmount();
    downloads.value = [];
    clock.restore();
    sinon.restore();
    dom.window.close();
    for (const name of ['window', 'document']) Reflect.deleteProperty(globalThis, name);
  });

  const links = (): HTMLAnchorElement[] => Array.from(document.querySelectorAll<HTMLAnchorElement>('.download a'));

  it('offers a file the terminal sent, under its own name', async () => {
    sinon.stub(URL, 'createObjectURL').returns('blob:file');
    new FileDownloader().buffer(`\x1b[5i${btoa('notes.txt')}:${btoa('hello')}\x1b[4i`);
    while (downloads.value.length === 0) await flush(); // eslint-disable-line no-await-in-loop -- until it is read
    await flush();
    expect(links().map(({ href, download, textContent }) => [href, download, textContent])).to.deep.equal([
      ['blob:file', 'notes.txt', 'notes.txt'],
    ]);
  });

  it('takes each away after a while, but not while the pointer or the keyboard is on it', async () => {
    const revoke = sinon.stub(URL, 'revokeObjectURL');
    offerDownload('one', 'blob:one');
    offerDownload('two', 'blob:two');
    await flush();
    const [first] = document.querySelectorAll('.download');
    const later = async (...events: string[]): Promise<(string | null)[]> => {
      for (const type of events) first.dispatchEvent(new dom.window.Event(type));
      await flush();
      clock.tick(10_000);
      await flush();
      return links().map(({ textContent }) => textContent);
    };
    expect(await later('pointerenter', 'focusin')).to.deep.equal(['one']);
    expect(revoke.args).to.deep.equal([['blob:two']]);
    expect(await later('pointerleave')).to.deep.equal(['one']);
    expect(await later('pointerenter', 'focusout')).to.deep.equal(['one']);
    expect(await later('pointerleave')).to.deep.equal([]);
  });
});
