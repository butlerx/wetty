import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import type { TreeTab } from '../state/tree';
import type { Workspace } from '../state/workspace';
import type { RefObject } from 'preact';

const DRAG_START = 5;

export interface Drag {
  id: string;
  /** The tab it would land beside. */
  target?: { id: string; side: 'before' | 'after' };
}

export interface Reorder {
  drag: Drag | undefined;
  /** Starts a drag, once the pointer has moved far enough. */
  press: (event: PointerEvent, id: string) => void;
  /** Moves a tab one place. */
  nudge: (id: string, down: boolean) => void;
}

const labels = (list: HTMLElement | null): HTMLElement[] =>
  Array.from(list?.querySelectorAll<HTMLElement>('.tree-label') ?? []);

/** Moves tabs about within one session, whose rows are in `list`. */
export function useReorder(workspace: Workspace, sessionId: string, list: RefObject<HTMLElement | null>): Reorder {
  const [drag, setDrag] = useState<Drag>();
  const nudged = useRef<string | undefined>(undefined);
  const release = useRef<() => void>(() => undefined);
  // The session may go, or the visit end, in the middle of a drag.
  useLayoutEffect(
    () => () => {
      release.current();
    },
    [],
  );

  // As they are now, not as they were when a drag began.
  const tabs = (): TreeTab[] => workspace.tree.peek().sessions.find((session) => session.id === sessionId)?.tabs ?? [];
  const move = (id: string, before?: string): void => {
    workspace.act({ type: 'move_window', window_id: id, before_window_id: before }, sessionId);
  };

  // Moving a row in the document can take the focus from it.
  const order = tabs()
    .map((tab) => tab.id)
    .join();
  useLayoutEffect(() => {
    const id = nudged.current;
    nudged.current = undefined;
    if (id === undefined || document.activeElement !== document.body) return;
    labels(list.current)
      .find((label) => label.dataset.windowId === id)
      ?.focus();
  }, [order, list]);

  return {
    drag,
    nudge: (id, down) => {
      const all = tabs();
      const index = all.findIndex((tab) => tab.id === id);
      if (index < 0 || (down ? index === all.length - 1 : index === 0)) return;
      nudged.current = id;
      move(id, all[down ? index + 2 : index - 1]?.id);
    },
    press: (event, id) => {
      // A finger scrolls the tree.
      if (event.button !== 0 || event.pointerType === 'touch') return;
      nudged.current = undefined;
      const from = event.clientY;
      let current: Drag | undefined;
      const follow = (next: PointerEvent): void => {
        if (current === undefined && Math.abs(next.clientY - from) < DRAG_START) return;
        const rows = labels(list.current);
        if (rows.length === 0) return;
        const below = rows.find((row) => {
          const box = row.getBoundingClientRect();
          return next.clientY < box.top + box.height / 2;
        });
        const beside = (below ?? rows[rows.length - 1]).dataset.windowId ?? id;
        current = { id, target: { id: beside, side: below === undefined ? 'after' : 'before' } };
        setDrag(current);
      };
      const stop = (end: Event): void => {
        release.current();
        if (current === undefined) return;
        setDrag(undefined);
        // The click that ends a drag doesn't open the tab.
        const swallow = (click: Event): void => {
          click.stopPropagation();
        };
        window.addEventListener('click', swallow, { capture: true, once: true });
        setTimeout(() => {
          window.removeEventListener('click', swallow, true);
        }, 0);
        const all = tabs();
        const index = all.findIndex((tab) => tab.id === id);
        if (end.type === 'pointercancel' || index < 0) return;
        const before = current.target?.side === 'before' ? current.target.id : undefined;
        if (before !== id && before !== all[index + 1]?.id) move(id, before);
      };
      release.current = () => {
        window.removeEventListener('pointermove', follow);
        window.removeEventListener('pointerup', stop);
        window.removeEventListener('pointercancel', stop);
      };
      window.addEventListener('pointermove', follow);
      window.addEventListener('pointerup', stop);
      window.addEventListener('pointercancel', stop);
    },
  };
}
