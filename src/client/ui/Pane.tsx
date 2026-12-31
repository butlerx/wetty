import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { css, FULL, type Rect } from '../state/layout';
import { Icon, IconButton } from './IconButton';
import { Notice } from './Notice';
import { classes } from './classes';
import type { PaneRegistry, WorkspacePane } from '../wetty/workspace/registry';
import type { Action } from '../wetty/workspace/types';
import type { JSX } from 'preact';

/** How long the server gets to say that a pane was closed, before and at most after it is asked. */
const SETTLE = 500;
const CHECK_LIMIT = 3000;

export interface PaneProps {
  id: string;
  sessionId: string;
  registry: PaneRegistry;
  title: string;
  rect: Rect;
  /** Whether its tab is the one on show. */
  shown: boolean;
  focused: boolean;
  zoomed: boolean;
  /** Whether another pane is zoomed in front of it. */
  behind: boolean;
  /** Whether it has the tab to itself. */
  alone: boolean;
  act: (action: Action) => void;
  /** Brings what the server has now, and resolves to whether it could. */
  check: () => Promise<boolean>;
}

/**
 * Why a pane lost its connection, once it is known to be more than that the pane is closing:
 * its connection ends before the server says that it is gone.
 */
function useProblem(problem: string | undefined, check: () => Promise<boolean>): string | undefined {
  const [confirmed, setConfirmed] = useState<string>();
  useLayoutEffect(() => {
    setConfirmed(undefined);
    if (problem === undefined) return undefined;
    let settled = false;
    const confirm = (): void => {
      if (!settled) setConfirmed(problem);
      settled = true;
    };
    const limit = setTimeout(confirm, SETTLE + CHECK_LIMIT);
    const timer = setTimeout(() => {
      void check().then((asked) => {
        if (asked) confirm();
      });
    }, SETTLE);
    return () => {
      settled = true;
      clearTimeout(limit);
      clearTimeout(timer);
    };
  }, [problem, check]);
  return problem === undefined ? undefined : confirmed;
}

/** A terminal and its header. The terminal lives as long as this does, and never moves in the document. */
export function Pane(props: PaneProps): JSX.Element {
  const { id, sessionId, registry, title, rect, shown, focused, zoomed, behind, alone, act, check } = props;
  const container = useRef<HTMLDivElement>(null);
  const [terminal, setTerminal] = useState<WorkspacePane>();

  useLayoutEffect(() => {
    if (container.current === null) return undefined;
    setTerminal(registry.get(id, sessionId, container.current));
    return () => {
      registry.remove(id);
    };
  }, [registry, id, sessionId]);

  const focus = (event: Event): void => {
    registry.activate(id);
    // A button makes a request of its own, and doesn't need the pane focused first.
    if ((event.target as Element).closest('button') !== null) return;
    if (!focused) act({ type: 'focus_block', block_id: id });
  };
  const problem = useProblem(terminal?.problem.value, check);
  const { left, top, width, height } = zoomed ? FULL : rect;

  return (
    <section
      class={classes({ 'workspace-pane': true, focused, zoomed, behind, dimmed: !focused && !alone && !zoomed })}
      style={{
        left: css(left),
        top: css(top),
        width: css(width),
        height: css(height),
        // The terminal's own background, for what surrounds it.
        '--pane': terminal?.background.value,
      }}
      hidden={!shown}
      data-block-id={id}
      aria-label={title}
      onFocusIn={focus}
      onPointerDown={focus}
    >
      <header class="workspace-pane-header">
        <Icon name="prompt" />
        <span class="workspace-pane-title">{title}</span>
        <span class="workspace-pane-actions">
          <IconButton
            icon="splitRight"
            label="Split pane right"
            onClick={() => {
              act({ type: 'new_split', block_id: id, direction: 'horizontal' });
            }}
          />
          <IconButton
            icon="splitDown"
            label="Split pane down"
            onClick={() => {
              act({ type: 'new_split', block_id: id, direction: 'vertical' });
            }}
          />
          {!alone && (
            <IconButton
              icon={zoomed ? 'restore' : 'zoom'}
              label={zoomed ? 'Restore pane' : 'Zoom pane'}
              onClick={() => {
                act({ type: 'zoom_block', block_id: id, zoom: !zoomed });
              }}
            />
          )}
          <IconButton
            icon="close"
            label="Close pane"
            onClick={() => {
              act({ type: 'close_block', block_id: id });
            }}
          />
        </span>
      </header>
      <div ref={container} class="workspace-terminal" />
      {problem !== undefined && (
        <Notice title="Disconnected" message={problem} action="Reconnect" onAction={() => terminal?.reconnect()} />
      )}
    </section>
  );
}
