import { element } from '../dom';
import type { Direction } from './types';

export const MIN_RATIO = 0.05;
export const MAX_RATIO = 0.95;
const KEY_STEP = 0.05;
const KEY_SETTLE = 250;

export const clampRatio = (ratio: number): number =>
  Number.isFinite(ratio) ? Math.min(MAX_RATIO, Math.max(MIN_RATIO, ratio)) : 0.5;

export interface Divider {
  element: HTMLElement;
  /** Puts a split's two sides on either side of the divider, at the server's ratio. */
  update(state: DividerState): void;
}

export interface DividerState {
  before: HTMLElement;
  after: HTMLElement;
  direction: Direction;
  ratio: number;
  /** Unset when the split can't be resized. */
  resize?: (ratio: number) => void;
}

/**
 * The border between two panes. Dragging it, or its arrow keys, resizes them at once and tells
 * the server when it stops. `hold` is called with whether a resize is under way.
 */
export function createDivider(hold: (held: boolean) => void): Divider {
  const node = element('div', 'workspace-divider');
  node.setAttribute('role', 'separator');
  node.setAttribute('aria-valuemin', String(MIN_RATIO * 100));
  node.setAttribute('aria-valuemax', String(MAX_RATIO * 100));
  let state: DividerState | undefined;
  let shown = 0.5;
  let settle: ReturnType<typeof setTimeout> | undefined;

  function show(ratio: number): void {
    if (state === undefined) return;
    shown = clampRatio(ratio);
    state.before.style.flex = `${String(shown)} 1 0`;
    state.after.style.flex = `${String(1 - shown)} 1 0`;
    node.setAttribute('aria-valuenow', String(Math.round(shown * 100)));
  }

  function commit(): void {
    clearTimeout(settle);
    settle = undefined;
    hold(false);
    if (state !== undefined && Math.abs(shown - state.ratio) >= 0.001) {
      state.resize?.(Math.round(shown * 1000) / 1000);
    }
  }

  node.addEventListener('pointerdown', (event) => {
    if (event.button !== 0 || state?.resize === undefined) return;
    event.preventDefault();
    node.setPointerCapture(event.pointerId);
    node.classList.add('dragging');
    hold(true);
    const horizontal = state.direction === 'horizontal';
    const from = horizontal ? event.clientX : event.clientY;
    const start = shown;
    const box = node.parentElement?.getBoundingClientRect();
    const own = node.getBoundingClientRect();
    const space = horizontal ? (box?.width ?? 0) - own.width : (box?.height ?? 0) - own.height;

    const move = (next: PointerEvent): void => {
      if (space > 0) show(start + ((horizontal ? next.clientX : next.clientY) - from) / space);
    };
    const stop = (end: Event): void => {
      node.removeEventListener('pointermove', move);
      node.removeEventListener('pointerup', stop);
      node.removeEventListener('pointercancel', stop);
      node.classList.remove('dragging');
      if (end.type === 'pointercancel') show(start);
      commit();
    };
    node.addEventListener('pointermove', move);
    node.addEventListener('pointerup', stop);
    node.addEventListener('pointercancel', stop);
  });
  node.addEventListener('dblclick', () => {
    if (state?.resize === undefined) return;
    show(0.5);
    commit();
  });
  node.addEventListener('keydown', (event) => {
    if (state?.resize === undefined) return;
    const [less, more] = state.direction === 'horizontal' ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown'];
    if (event.key !== less && event.key !== more) return;
    event.preventDefault();
    hold(true);
    show(shown + (event.key === more ? KEY_STEP : -KEY_STEP));
    clearTimeout(settle);
    settle = setTimeout(commit, KEY_SETTLE);
  });

  return {
    element: node,
    update(next): void {
      state = next;
      // The line between panes side by side is itself vertical.
      node.setAttribute('aria-orientation', next.direction === 'horizontal' ? 'vertical' : 'horizontal');
      node.setAttribute(
        'aria-label',
        next.direction === 'horizontal' ? 'Resize left and right' : 'Resize top and bottom',
      );
      node.setAttribute('aria-disabled', String(next.resize === undefined));
      node.tabIndex = next.resize === undefined ? -1 : 0;
      show(next.ratio);
    },
  };
}
