import { expect } from 'chai';
import 'mocha';

import { paneName, sessionName, tabName } from './names';

describe('automatic names', () => {
  it('names a pane for its title, else its program, with the folder beside it once', () => {
    const summary = { block_id: 'b', title: 'notes.md', program: 'vim', folder: '~/code' };
    expect(paneName(summary, 'shell')).to.deep.equal({ label: 'notes.md', hint: '~/code' });
    expect(paneName({ ...summary, title: null }).label).to.equal('vim');
    expect(paneName({ ...summary, title: 'alice@host: ~/code' }).hint).to.equal(undefined);
    expect(paneName(undefined, 'shell')).to.deep.equal({ label: 'shell', hint: undefined });
    expect(paneName(undefined).label).to.equal('Terminal');
  });

  it('prefers the name somebody gave a tab over its pane', () => {
    expect(tabName('Logs', { label: 'tail' }, 0)).to.deep.equal({ label: 'Logs', hint: 'tail', given: true });
    expect(tabName('Window 89abcdef', { label: 'tail' }, 0)).to.deep.equal({ label: 'tail' });
    expect(tabName(null, undefined, 1)).to.deep.equal({ label: 'Tab 2' });
  });

  it('names a session for the first folder away from home', () => {
    expect(sessionName('quiet-meadow', true, ['~', null, '~/code/wetty', '/srv']).label).to.equal('wetty');
    expect(sessionName('quiet-meadow', true, ['~']).label).to.equal('quiet-meadow');
    expect(sessionName('quiet-meadow', true, ['/']).label).to.equal('/');
    expect(sessionName('quiet-meadow', false, ['/srv'])).to.deep.equal({ label: 'quiet-meadow', given: true });
  });
});
