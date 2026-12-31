import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { recall, remember } from './storage';
import type { JSX } from 'preact';

const WIDTH_KEY = 'wetty:sidebar-width';
/** Pixels. The styles have the same default. */
const WIDTH = { min: 200, usual: 320, max: 600 };
const STEP = 16;

const within = (width: number): number => Math.round(Math.min(Math.max(width, WIDTH.min), WIDTH.max));

/** The sidebar's edge, to drag or to move with the arrow keys. A double click undoes that. */
export function ResizeEdge({ aside }: { aside: HTMLElement }): JSX.Element {
  const [width, setWidth] = useState(() => within(Number(recall(WIDTH_KEY)) || WIDTH.usual));
  const latest = useRef(width);
  /** Where the sidebar starts, for as long as its edge is dragged. */
  const [from, setFrom] = useState<number>();

  useLayoutEffect(() => {
    aside.style.setProperty('--sidebar-width', `${String(width)}px`);
  }, [aside, width]);

  function resize(next: number): void {
    latest.current = within(next);
    setWidth(latest.current);
  }
  const settle = (): void => {
    remember(WIDTH_KEY, String(latest.current));
  };

  return (
    <div
      class={from === undefined ? 'sidebar-edge' : 'sidebar-edge dragging'}
      tabIndex={0}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      aria-valuemin={WIDTH.min}
      aria-valuemax={WIDTH.max}
      aria-valuenow={width}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        // The styles may show it narrower than it was set.
        setFrom(event.clientX - aside.getBoundingClientRect().width);
      }}
      onPointerMove={(event) => {
        if (from !== undefined) resize(event.clientX - from);
      }}
      onLostPointerCapture={() => {
        setFrom(undefined);
        settle();
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        resize(latest.current + (event.key === 'ArrowRight' ? STEP : -STEP));
        settle();
      }}
      onDblClick={() => {
        resize(WIDTH.usual);
        settle();
      }}
    />
  );
}
