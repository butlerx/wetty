import { expect } from 'chai';
import 'mocha';

import { groups, isOptions, keyOf, toDraft, toOptions } from './settings';
import { defaults } from './settingsFields';
import type { Options } from '../wetty/term/options';

const minimal: Options = { wettyFitTerminal: true, wettyVoid: 0, xterm: { fontSize: 22 } };

describe('settings', () => {
  it('has each setting once', () => {
    const keys = groups.flatMap(({ fields }) => fields.map(keyOf));
    expect(groups.map(({ fields }) => fields.length)).to.deep.equal([16, 21, 15]);
    expect(new Set(keys).size).to.equal(keys.length);
  });

  it('shows the defaults for what the options leave out', () => {
    const draft = toDraft(minimal);
    expect(draft['xterm.fontSize']).to.equal('22');
    expect(draft['xterm.scrollback']).to.equal('1000');
    expect(draft.wettyFitTerminal).to.equal(true);
    expect(draft['xterm.allowProposedApi']).to.equal(true);
    expect(draft['xterm.wordSeparator']).to.equal(JSON.stringify(defaults.xterm.wordSeparator));
    expect(draft['xterm.theme.selection']).to.equal('#ffffff');
    expect(draft.wettyVoid).to.equal('0.3');
  });

  it('keeps the options through the form', () => {
    const saved = toOptions(toDraft(minimal));
    expect(saved?.xterm).to.include({ fontSize: 22, scrollback: 1000, lineHeight: 1 });
    // Blank, so left to the terminal.
    expect(saved?.xterm).not.to.have.property('bellSound');
    expect(saved && toOptions(toDraft(saved))).to.deep.equal(saved);
  });

  it('keeps numbers within their limits, and reads what is not one as zero', () => {
    const draft = toDraft(minimal);
    expect(toOptions({ ...draft, 'xterm.fontSize': '1' })?.xterm.fontSize).to.equal(4);
    expect(toOptions({ ...draft, 'xterm.fontSize': '' })?.xterm.fontSize).to.equal(4);
    expect(toOptions({ ...draft, 'xterm.scrollback': 'x' })?.xterm.scrollback).to.equal(0);
  });

  it('leaves out a number that was cleared, where the terminal can do without', () => {
    const draft = toDraft({ ...minimal, xterm: { fontSize: 22, cols: 80, rows: 24 } });
    const saved = toOptions({ ...draft, 'xterm.cols': '', 'xterm.rows': ' ' });
    expect(saved?.xterm).not.to.have.any.keys('cols', 'rows');
    expect(toOptions({ ...draft, 'xterm.cols': '' })?.xterm.rows).to.equal(24);
  });

  it('puts the opacity of a selection in its colour, always as two digits', () => {
    const draft = toDraft(minimal);
    for (const [opacity, digits] of [
      ['0', '00'],
      ['0.03', '08'],
      ['1', 'ff'],
      ['7', 'ff'],
    ]) {
      const saved = toOptions({ ...draft, wettyVoid: opacity });
      expect((saved?.xterm.theme as { selection: string }).selection).to.equal(`#ffffff${digits}`);
      expect(saved?.wettyVoid).to.equal(0);
    }
    const plain = toDraft({ ...minimal, xterm: { fontSize: 14, theme: { selection: '#112233' } } });
    expect(plain.wettyVoid).to.equal('1');
  });

  it('stands for nothing while its JSON is unfinished', () => {
    const draft = toDraft(minimal);
    expect(toOptions({ ...draft, 'xterm.wordSeparator': '"unfinished' })).to.equal(undefined);
    expect(toOptions({ ...draft, 'xterm.wordSeparator': '"-"' })?.xterm.wordSeparator).to.equal('-');
  });

  it('knows options from anything else', () => {
    expect(isOptions(minimal)).to.equal(true);
    for (const value of [
      null,
      { xterm: [] },
      { wettyFitTerminal: 'yes', wettyVoid: 0, xterm: { fontSize: 14 } },
      { wettyFitTerminal: true, wettyVoid: 0, xterm: { fontSize: 'large' } },
    ]) {
      expect(isOptions(value)).to.equal(false);
    }
  });
});
