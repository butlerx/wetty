import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { clampRatio, css, GAP, MAX_RATIO, MIN_RATIO, type PlacedDivider } from '../state/layout';
import type { JSX, TargetedPointerEvent } from 'preact';

const KEY_STEP = 0.05;
const KEY_SETTLE = 250;

export interface DividerProps {
  divider: PlacedDivider;
  hidden: boolean;
  /** Called with whether a resize is under way. */
  hold: (held: boolean) => void;
  /** Shows the split at another ratio. */
  show: (ratio: number) => void;
  /** Tells the server, once the visitor is done. */
  resize: (ratio: number) => void;
}

/** The border between two panes. Dragging it, or its arrow keys, resizes them at once. */
export function Divider(props: DividerProps): JSX.Element {
  const { divider, hidden } = props;
  const horizontal = divider.direction === 'horizontal';
  const fixed = divider.sides === undefined;
  const [dragging, setDragging] = useState(false);
  // A drag outlives the drawing it began in.
  const latest = useRef(props);
  latest.current = props;
  const ratio = useRef(divider.ratio);
  ratio.current = divider.ratio;
  const settle = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const held = useRef(false);

  const hold = (value: boolean): void => {
    held.current = value;
    latest.current.hold(value);
  };
  const show = (next: number): void => {
    ratio.current = clampRatio(next);
    latest.current.show(ratio.current);
  };
  const commit = (): void => {
    clearTimeout(settle.current);
    hold(false);
    if (Math.abs(ratio.current - latest.current.divider.settled) >= 0.001) {
      latest.current.resize(Math.round(ratio.current * 1000) / 1000);
    }
  };

  // Another client may close the split while it is held.
  useLayoutEffect(
    () => () => {
      clearTimeout(settle.current);
      if (held.current) latest.current.hold(false);
    },
    [],
  );

  const press = (event: TargetedPointerEvent<HTMLDivElement>): void => {
    if (event.button !== 0 || fixed) return;
    event.preventDefault();
    // What the arrow keys did last is sent with the drag, not in the middle of it.
    clearTimeout(settle.current);
    const node = event.currentTarget;
    node.setPointerCapture(event.pointerId);
    setDragging(true);
    hold(true);
    const from = horizontal ? event.clientX : event.clientY;
    const start = ratio.current;
    const stage = node.parentElement?.getBoundingClientRect();
    const size = (horizontal ? stage?.width : stage?.height) ?? 0;
    const area = horizontal ? divider.area.width : divider.area.height;
    const space = area.share * size + area.pixels - GAP;

    const move = (next: PointerEvent): void => {
      if (space > 0) show(start + ((horizontal ? next.clientX : next.clientY) - from) / space);
    };
    const stop = (end: Event): void => {
      node.removeEventListener('pointermove', move);
      node.removeEventListener('pointerup', stop);
      node.removeEventListener('pointercancel', stop);
      if (!held.current) return;
      setDragging(false);
      if (end.type === 'pointercancel') show(start);
      commit();
    };
    node.addEventListener('pointermove', move);
    node.addEventListener('pointerup', stop);
    node.addEventListener('pointercancel', stop);
  };

  const { left, top, width, height } = divider.rect;
  return (
    <div
      class={dragging ? 'workspace-divider dragging' : 'workspace-divider'}
      style={{ left: css(left), top: css(top), width: css(width), height: css(height) }}
      hidden={hidden}
      role="separator"
      tabIndex={fixed ? -1 : 0}
      data-direction={divider.direction}
      // The line between panes side by side is itself vertical.
      aria-orientation={horizontal ? 'vertical' : 'horizontal'}
      aria-label={horizontal ? 'Resize left and right' : 'Resize top and bottom'}
      aria-disabled={fixed}
      aria-valuemin={MIN_RATIO * 100}
      aria-valuemax={MAX_RATIO * 100}
      aria-valuenow={Math.round(divider.ratio * 100)}
      onPointerDown={press}
      onDblClick={() => {
        if (fixed) return;
        show(0.5);
        commit();
      }}
      onKeyDown={(event) => {
        const [less, more] = horizontal ? ['ArrowLeft', 'ArrowRight'] : ['ArrowUp', 'ArrowDown'];
        if (fixed || dragging || (event.key !== less && event.key !== more)) return;
        event.preventDefault();
        hold(true);
        show(ratio.current + (event.key === more ? KEY_STEP : -KEY_STEP));
        clearTimeout(settle.current);
        settle.current = setTimeout(commit, KEY_SETTLE);
      }}
    />
  );
}
