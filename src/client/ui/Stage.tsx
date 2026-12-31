import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { arrange, css } from '../state/layout';
import { Divider } from './Divider';
import { Notice } from './Notice';
import { Pane } from './Pane';
import type { Workspace } from '../state/workspace';
import type { PaneRegistry } from '../wetty/workspace/registry';
import type { SessionView } from '../wetty/workspace/types';
import type { JSX } from 'preact';

interface StageProps {
  workspace: Workspace;
  registry: PaneRegistry;
}

/** What a split was dragged to, and the view on show then. */
interface Dragged {
  view: SessionView;
  ratio: number;
}

/** Where each of `keys` comes in the order they first appeared, whatever order they are in now. */
function useArrival(keys: ReadonlySet<string>): (key: string) => number {
  const order = useRef<string[]>([]);
  const known = order.current.filter((key) => keys.has(key));
  order.current = [...known, ...[...keys].filter((key) => !known.includes(key))];
  return (key) => order.current.indexOf(key);
}

/**
 * The open session's panes, every tab's, side by side in the document and placed by their styles.
 * Nothing moves a terminal from one element to another, whatever becomes of the layout.
 */
function Panes({ workspace, registry, view }: StageProps & { view: SessionView }): JSX.Element {
  const [dragged, setDragged] = useState<ReadonlyMap<string, Dragged>>(new Map());
  const held = useRef(new Set<string>());
  // One in hand stays where the visitor has it; one let go, until the server answers with another view.
  const isInUse = ([key, drag]: [string, Dragged]): boolean => held.current.has(key) || drag.view === view;
  const ratios = new Map([...dragged].filter(isInUse).map(([key, { ratio }]) => [key, ratio]));
  const show = (key: string, ratio: number): void => {
    // Without those no longer in use, each of which holds on to a whole view.
    setDragged((all) => new Map([...all].filter(isInUse)).set(key, { view, ratio }));
  };
  const hold = (key: string, value: boolean): void => {
    if (value) held.current.add(key);
    else held.current.delete(key);
    workspace.hold(held.current.size > 0);
  };
  const windows = view.windows ?? [];
  const activeIndex = windows.findIndex((win) => win.window_id === view.active_window_id);
  const active = activeIndex < 0 ? undefined : windows[activeIndex];
  const focusRequest = workspace.focusRequest.value;
  const { act } = workspace;

  const seen = new Set<string>();
  const tabs = windows.map((win) => {
    const placed = arrange(win, ratios);
    const panes = placed.panes.filter(({ block }) => !seen.has(block.block_id));
    for (const { block } of panes) seen.add(block.block_id);
    return { win, shown: win === active, ...placed, panes };
  });
  const panes = tabs.flatMap(({ win, shown, zoomed, panes: own }) =>
    own.map(({ block, rect }) => ({
      id: block.block_id,
      title: workspace.paneTitle(block),
      rect,
      shown,
      focused: win.focused_block_id === block.block_id,
      zoomed: zoomed === block.block_id,
      behind: zoomed !== undefined && zoomed !== block.block_id,
      alone: own.length === 1,
    })),
  );
  const dividers = tabs.flatMap(({ shown, zoomed, dividers: own }) =>
    own.map((divider) => ({ divider, hidden: !shown || zoomed !== undefined })),
  );
  // In the order they came, so that a new layout doesn't reorder them in the document either:
  // moving an element there can take the keyboard from it.
  const paneArrival = useArrival(seen);
  panes.sort((a, b) => paneArrival(a.id) - paneArrival(b.id));
  const dividerArrival = useArrival(new Set(dividers.map(({ divider }) => divider.key)));
  dividers.sort((a, b) => dividerArrival(a.divider.key) - dividerArrival(b.divider.key));

  useLayoutEffect(() => {
    registry.activate(active?.focused_block_id);
    for (const block of (active?.layers ?? []).flatMap((layer) => layer.blocks ?? [])) {
      registry.find(block.block_id)?.fit();
    }
    // Only for another view: a redraw mustn't take the terminal's settings back from a pane just clicked.
  }, [registry, view]);
  useLayoutEffect(() => {
    if (focusRequest !== undefined) registry.find(focusRequest.blockId)?.focus();
  }, [registry, focusRequest]);

  return (
    <section
      class="workspace-content"
      aria-label={active === undefined ? undefined : workspace.tabTitle(active, activeIndex)}
    >
      {panes.map((pane) => (
        <Pane
          key={pane.id}
          {...pane}
          sessionId={view.session_id}
          registry={registry}
          act={act}
          check={workspace.check}
        />
      ))}
      {dividers.map(({ divider, hidden }) => (
        <Divider
          key={divider.key}
          divider={divider}
          hidden={hidden}
          hold={(value) => {
            hold(divider.key, value);
          }}
          show={(ratio) => {
            show(divider.key, ratio);
          }}
          resize={(ratio) => {
            show(divider.key, ratio);
            if (divider.sides === undefined) return;
            act({
              type: 'resize_pane',
              before_block_id: divider.sides.before,
              after_block_id: divider.sides.after,
              direction: divider.direction,
              ratio,
            });
          }}
        />
      ))}
      {tabs.flatMap(({ shown, notes, zoomed }) =>
        notes.map(({ key, text, rect }) => (
          <div
            key={key}
            class="workspace-note"
            style={{ left: css(rect.left), top: css(rect.top), width: css(rect.width), height: css(rect.height) }}
            hidden={!shown || zoomed !== undefined}
          >
            <p class="workspace-placeholder">{text}</p>
          </div>
        )),
      )}
      {windows.length === 0 && (
        <Notice
          title="No tabs"
          message="Every tab in this session is closed. Open one to start a shell."
          action="New tab"
          onAction={() => {
            act({ type: 'new_window' });
          }}
        />
      )}
    </section>
  );
}

/** What the workspace shows beside its sidebar. */
export function Stage({ workspace, registry }: StageProps): JSX.Element {
  const view = workspace.view.value;
  const { sessions, creating } = workspace.tree.value;
  if (view !== undefined) {
    return <Panes key={view.session_id} workspace={workspace} registry={registry} view={view} />;
  }
  return (
    <div class="workspace-content">
      {workspace.createFailed.value && sessions.length === 0 ? (
        <Notice
          title="No session"
          message="Start a session to open a terminal."
          action="New session"
          disabled={creating}
          onAction={workspace.newSession}
        />
      ) : (
        <p class="workspace-loading">Loading…</p>
      )}
    </div>
  );
}
