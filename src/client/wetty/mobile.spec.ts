import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';

import { mobileKeyboard } from './mobile';

describe('mobile keyboard', () => {
  it('sets up only the terminal in the given container', () => {
    const { document } = new JSDOM('<div><i class="xterm-screen"></i></div><p><i class="xterm-screen"></i></p>').window;
    const [other, own] = Array.from(document.querySelectorAll('.xterm-screen'));
    const container = document.querySelector('p');
    if (container === null) throw new Error('Missing container');
    mobileKeyboard(container);
    expect(own.getAttribute('contenteditable')).to.equal('true');
    expect(own.getAttribute('autocorrect')).to.equal('false');
    expect(other.hasAttribute('contenteditable')).to.equal(false);
  });
});
