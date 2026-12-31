import { expect } from 'chai';
import 'mocha';

import { arrange, css, type Rect } from './layout';
import type { RexLayout, RexWindow } from '../wetty/workspace/types';

const tab = (layout: RexLayout, ids: string[], more: Partial<RexWindow> = {}): RexWindow => ({
  window_id: 'w',
  layers: [
    {
      kind: 'tiled',
      layout,
      blocks: ids.map((id) => ({ block_id: id, creator_name: 'com.superlogical.terminal' })),
    },
  ],
  ...more,
});

const split = (direction: 'horizontal' | 'vertical', ratio: number, a: RexLayout, b: RexLayout, id?: string) => ({
  split: { split_id: id, direction, ratio, before: a, after: b },
});

/** A rectangle in pixels, on a stage of 1008 by 808. */
const pixels = ({ left, top, width, height }: Rect): number[] => {
  const on = (size: number, { share, pixels: more }: Rect['left']): number => Math.round(share * size + more);
  return [on(1008, left), on(808, top), on(1008, width), on(808, height)];
};

describe('pane layout', () => {
  it('gives a lone pane the whole tab', () => {
    const { panes, dividers } = arrange(tab({ block_id: 'a' }, ['a']));
    expect(panes.map(({ rect }) => Object.values(rect).map(css))).to.deep.equal([['0%', '0%', '100%', '100%']]);
    expect(dividers).to.deep.equal([]);
  });

  it('shares what the dividers leave, however deep the splits', () => {
    const inner = split('vertical', 0.5, { block_id: 'b' }, { block_id: 'c' });
    const { panes, dividers } = arrange(tab(split('horizontal', 0.6, { block_id: 'a' }, inner), ['a', 'b', 'c']));
    expect(panes.map(({ block, rect }) => [block.block_id, ...pixels(rect)])).to.deep.equal([
      ['a', 0, 0, 600, 808],
      ['b', 608, 0, 400, 400],
      ['c', 608, 408, 400, 400],
    ]);
    expect(dividers.map(({ rect }) => pixels(rect))).to.deep.equal([
      [600, 0, 8, 808],
      [608, 400, 400, 8],
    ]);
    expect(css(panes[0].rect.width)).to.equal('calc(60% - 4.8px)');
  });

  it('keeps the key of a split Rex names when another goes around it', () => {
    const inner = split('horizontal', 0.5, { block_id: 'a' }, { block_id: 'b' }, 's1');
    const [before] = arrange(tab(inner, ['a', 'b'])).dividers;
    const outer = split('vertical', 0.5, { block_id: 'c' }, inner, 's2');
    expect(arrange(tab(outer, ['a', 'b', 'c'])).dividers.map(({ key }) => key)).to.include(before.key);
  });

  it('puts what is dragged in place of the server’s ratio, within limits', () => {
    const win = tab(split('horizontal', 0.5, { block_id: 'a' }, { block_id: 'b' }, 's1'), ['a', 'b']);
    const [{ key, ratio, sides }] = arrange(win).dividers;
    expect([ratio, sides]).to.deep.equal([0.5, { before: 'a', after: 'b' }]);
    expect(arrange(win, new Map([[key, 2]])).dividers[0].ratio).to.equal(0.95);
    expect(arrange(win, new Map([[key, NaN]])).dividers[0].ratio).to.equal(0.5);
  });

  it('explains what it cannot show, and shows no pane twice', () => {
    const twice = arrange(tab(split('horizontal', 0.5, { block_id: 'a' }, { block_id: 'a' }), ['a']));
    expect([twice.panes.length, twice.notes.length]).to.deep.equal([1, 1]);
    expect(arrange(tab({ block_id: 'gone' }, [])).notes[0].text).to.contain('missing');
    expect(arrange(tab({}, [])).notes[0].text).to.contain("can't show this layout");
    expect(arrange({ window_id: 'w' }).notes[0].text).to.equal('This tab has no panes.');
  });

  it('leaves room below for a note about floating panes', () => {
    const win = tab({ block_id: 'a' }, ['a']);
    win.layers?.push({ kind: 'floating' });
    const { panes, notes } = arrange(win);
    expect(pixels(panes[0].rect)).to.deep.equal([0, 0, 1008, 711]);
    expect(pixels(notes[0].rect)).to.deep.equal([0, 711, 1008, 97]);
  });

  it('leaves the panes half of the tab, whatever its height and however many notes there are', () => {
    const win = tab({ block_id: 'a' }, ['a']);
    win.layers?.push(...Array.from({ length: 20 }, () => ({ kind: 'floating' })));
    const { panes, notes } = arrange(win);
    expect(panes[0].rect.height).to.deep.equal({ share: 0.5, pixels: 0 });
    for (const { rect } of notes) {
      expect(rect.top.pixels).to.equal(0);
      expect(rect.top.share).to.be.within(0.5, 1);
      expect(rect.height).to.deep.equal({ share: 0.025, pixels: 0 });
    }
  });

  it('zooms only a pane that is there', () => {
    expect(arrange(tab({ block_id: 'a' }, ['a'], { zoomed_block_id: 'a' })).zoomed).to.equal('a');
    expect(arrange(tab({ block_id: 'a' }, ['a'], { zoomed_block_id: 'b' })).zoomed).to.equal(undefined);
  });
});
