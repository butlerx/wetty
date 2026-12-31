/** Where a tab's panes go: its tree of splits, worked out as one flat list of rectangles. */
import type { Direction, RexBlock, RexLayout, RexWindow } from '../wetty/workspace/types';

const TERMINAL = 'com.superlogical.terminal';
/** Pixels between two panes, which their divider fills. */
export const GAP = 8;
/** The share of the height for a line about panes that can't be shown, below those that can. */
const NOTE = 0.12;
/** The most that such lines take together, however many there are. */
const MAX_NOTES = 0.5;
export const MIN_RATIO = 0.05;
export const MAX_RATIO = 0.95;

export const clampRatio = (ratio: number): number =>
  Number.isFinite(ratio) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ratio)) : 0.5;

/** A share of the stage, and pixels besides. */
export interface Length {
  share: number;
  pixels: number;
}

export interface Rect {
  left: Length;
  top: Length;
  width: Length;
  height: Length;
}

export interface PlacedPane {
  block: RexBlock;
  rect: Rect;
}

export interface PlacedDivider {
  /** Stays the same when the layout around the split changes, where Rex names the split. */
  key: string;
  direction: Direction;
  rect: Rect;
  /** The whole split: both sides and the divider. */
  area: Rect;
  ratio: number;
  /** The server's ratio, whatever is being dragged. */
  settled: number;
  /** A block on either side, by which Rex knows the split. Unset when it can't be resized. */
  sides?: { before: string; after: string };
}

export interface PlacedNote {
  key: string;
  text: string;
  rect: Rect;
}

export interface Arrangement {
  panes: PlacedPane[];
  dividers: PlacedDivider[];
  notes: PlacedNote[];
  zoomed?: string;
}

const length = (share: number, pixels = 0): Length => ({ share, pixels });
const add = (a: Length, b: Length): Length => length(a.share + b.share, a.pixels + b.pixels);
const part = (a: Length, ratio: number): Length => length(a.share * ratio, a.pixels * ratio);

export const FULL: Rect = { left: length(0), top: length(0), width: length(1), height: length(1) };

const round = (value: number): string => String(Math.round(value * 10_000) / 10_000);

/** A length as CSS has it. */
export function css({ share, pixels }: Length): string {
  const percent = `${round(share * 100)}%`;
  if (Math.abs(pixels) < 0.0001) return percent;
  return `calc(${percent} ${pixels < 0 ? '-' : '+'} ${round(Math.abs(pixels))}px)`;
}

/** Cuts `area` in two at `ratio`, with a gap between. */
function cut(area: Rect, direction: Direction, ratio: number): { before: Rect; gap: Rect; after: Rect } {
  const [start, size] = direction === 'horizontal' ? (['left', 'width'] as const) : (['top', 'height'] as const);
  const space = add(area[size], length(0, -GAP));
  const first = part(space, ratio);
  const middle = add(area[start], first);
  return {
    before: { ...area, [size]: first },
    gap: { ...area, [start]: middle, [size]: length(0, GAP) },
    after: { ...area, [start]: add(middle, length(0, GAP)), [size]: part(space, 1 - ratio) },
  };
}

function firstBlock(layout?: RexLayout): string | undefined {
  if (layout?.block_id !== undefined) return layout.block_id;
  return layout?.split === undefined ? undefined : (firstBlock(layout.split.before) ?? firstBlock(layout.split.after));
}

/** `ratios` holds what the visitor is dragging, by divider, in place of the server's. */
export function arrange(win: RexWindow, ratios: ReadonlyMap<string, number> = new Map<string, number>()): Arrangement {
  const placed: Arrangement = { panes: [], dividers: [], notes: [] };
  const seen = new Set<string>();
  const used = new Set<string>();
  const note = (key: string, text: string, rect: Rect): void => {
    placed.notes.push({ key, text, rect });
  };

  function place(node: RexLayout | undefined, blocks: Map<string, RexBlock>, area: Rect, key: string): void {
    if (node?.block_id !== undefined) {
      const block = blocks.get(node.block_id);
      if (block === undefined) {
        note(key, "This pane is missing from Rex's answer.", area);
      } else if (block.creator_name !== TERMINAL || seen.has(block.block_id)) {
        const kind = block.creator_name ?? block.flavor ?? 'unknown';
        note(key, `WeTTY can't show this kind of pane (${kind}). It is still open in Rex.`, area);
      } else {
        seen.add(block.block_id);
        placed.panes.push({ block, rect: area });
      }
      return;
    }
    const split = node?.split;
    if (
      split?.before === undefined ||
      split.after === undefined ||
      !['horizontal', 'vertical'].includes(split.direction)
    ) {
      note(key, "WeTTY can't show this layout. Its panes are still open in Rex.", area);
      return;
    }
    const ownKey = `${win.window_id}/${split.split_id ?? ''}`;
    const splitKey = split.split_id === undefined || used.has(ownKey) ? `${key}/split` : ownKey;
    used.add(splitKey);
    const ratio = clampRatio(ratios.get(splitKey) ?? split.ratio);
    const { before, gap, after } = cut(area, split.direction, ratio);
    const [beforeId, afterId] = [firstBlock(split.before), firstBlock(split.after)];
    placed.dividers.push({
      key: splitKey,
      direction: split.direction,
      rect: gap,
      area,
      ratio,
      settled: clampRatio(split.ratio),
      sides: beforeId === undefined || afterId === undefined ? undefined : { before: beforeId, after: afterId },
    });
    place(split.before, blocks, before, `${splitKey}/before`);
    place(split.after, blocks, after, `${splitKey}/after`);
  }

  const layers = (win.layers ?? []).map((layer, index) => ({
    layer,
    key: `${win.window_id}/${layer.layer_id ?? String(index)}`,
  }));
  if (layers.length === 0) note(win.window_id, 'This tab has no panes.', FULL);
  const tiled = layers.filter(({ layer }) => layer.kind === 'tiled');
  const others = layers.filter(({ layer }) => layer.kind !== 'tiled');
  // Side by side is for splits: layers go one above the other, with the notes last.
  const notes = tiled.length > 0 ? Math.min(NOTE * others.length, MAX_NOTES) : 1;
  const noteHeight = length(notes / Math.max(others.length, 1));
  const tiledHeight = length((1 - notes) / Math.max(tiled.length, 1));
  tiled.forEach(({ layer, key }, index) => {
    place(
      layer.layout ?? undefined,
      new Map((layer.blocks ?? []).map((block) => [block.block_id, block])),
      { ...FULL, top: part(tiledHeight, index), height: tiledHeight },
      key,
    );
  });
  others.forEach(({ layer, key }, index) => {
    const top = add(part(tiledHeight, tiled.length), part(noteHeight, index));
    note(key, `WeTTY can't show ${layer.kind || 'unknown'} panes. They are still open in Rex.`, {
      ...FULL,
      top,
      height: noteHeight,
    });
  });
  const zoomed = win.zoomed_block_id ?? win.tiled_zoomed_block_id;
  if (zoomed !== undefined && seen.has(zoomed)) placed.zoomed = zoomed;
  return placed;
}
