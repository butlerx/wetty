import { children, describe, element, icon, iconButton } from '../dom';
import { clampRatio, createDivider, type Divider } from './divider';
import { type Action, type RexBlock, type RexLayout, type RexWindow, type SessionView } from './types';
import type { PaneRegistry } from './registry';

const TERMINAL = 'com.superlogical.terminal';

interface PaneNode {
  element: HTMLElement;
  title: HTMLElement;
  zoom: HTMLButtonElement;
}

interface SplitNode {
  element: HTMLElement;
  divider: Divider;
}

export interface StageOptions {
  registry: PaneRegistry;
  act: (action: Action) => void;
  /** Called with whether the visitor is moving a split, which a new view must not disturb. */
  hold: (held: boolean) => void;
  paneTitle: (block: RexBlock) => string;
  tabTitle: (win: RexWindow, index: number) => string;
  /** Shown in place of a session without tabs. */
  noTabs: HTMLElement;
}

export interface Stage {
  element: HTMLElement;
  render(view: SessionView): void;
  /** Lets go of every pane and shows `placeholder` instead. */
  clear(placeholder: HTMLElement): void;
}

function firstBlock(layout?: RexLayout): string | undefined {
  return (
    layout?.block_id ??
    (layout?.split === undefined ? undefined : (firstBlock(layout.split.before) ?? firstBlock(layout.split.after)))
  );
}

const zoomedBlock = (win: RexWindow): string | undefined => win.zoomed_block_id ?? win.tiled_zoomed_block_id;

const placeholder = (text: string): HTMLElement => element('p', 'workspace-placeholder', text);

/** The selected session's tabs, each a tree of split panes. Nodes are kept from one view to the next. */
export function createStage({ registry, act, hold, paneTitle, tabTitle, noTabs }: StageOptions): Stage {
  const root = element('div', 'workspace-content');
  const paneNodes = new Map<string, PaneNode>();
  const splits = new Map<string, SplitNode>();
  const panels = new Map<string, HTMLElement>();
  let current: SessionView | undefined;

  const activeWindow = (): RexWindow | undefined =>
    current?.windows?.find((item) => item.window_id === current?.active_window_id);

  function createPane(id: string, sessionId: string): PaneNode {
    const node = element('section', 'workspace-pane');
    node.dataset.blockId = id;
    const heading = element('header', 'workspace-pane-header');
    const title = element('span', 'workspace-pane-title');
    const actions = element('span', 'workspace-pane-actions');
    const zoom = iconButton('zoom', 'Zoom pane', () => {
      act({ type: 'zoom_block', block_id: id, zoom: !node.classList.contains('zoomed') });
    });
    actions.append(
      iconButton('splitRight', 'Split pane right', () => {
        act({ type: 'new_split', block_id: id, direction: 'horizontal' });
      }),
      iconButton('splitDown', 'Split pane down', () => {
        act({ type: 'new_split', block_id: id, direction: 'vertical' });
      }),
      zoom,
      iconButton('close', 'Close pane', () => {
        act({ type: 'close_block', block_id: id });
      }),
    );
    heading.append(icon('prompt'), title, actions);
    const container = element('div', 'workspace-terminal');
    node.append(heading, container);
    const focus = (event: Event): void => {
      registry.activate(id);
      // A button makes a request of its own, and doesn't need the pane focused first.
      if ((event.target as Element).closest('button') !== null) return;
      if (activeWindow()?.focused_block_id !== id) act({ type: 'focus_block', block_id: id });
    };
    node.addEventListener('focusin', focus);
    node.addEventListener('pointerdown', focus);
    const created = { element: node, title, zoom };
    paneNodes.set(id, created);
    registry.get(id, sessionId, container);
    return created;
  }

  function pane(block: RexBlock, win: RexWindow, sessionId: string, live: Set<string>): HTMLElement {
    const id = block.block_id;
    live.add(id);
    const node = paneNodes.get(id) ?? createPane(id, sessionId);
    const title = paneTitle(block);
    node.title.textContent = title;
    node.element.setAttribute('aria-label', title);
    node.element.classList.toggle('focused', win.focused_block_id === id);
    const zoomed = zoomedBlock(win) === id;
    if (node.element.classList.contains('zoomed') !== zoomed) {
      node.element.classList.toggle('zoomed', zoomed);
      node.zoom.replaceChildren(icon(zoomed ? 'restore' : 'zoom'));
      describe(node.zoom, zoomed ? 'Restore pane' : 'Zoom pane');
    }
    return node.element;
  }

  function layout(
    node: RexLayout | undefined,
    blocks: Map<string, RexBlock>,
    win: RexWindow,
    sessionId: string,
    key: string,
    live: Set<string>,
    used: Set<string>,
  ): HTMLElement {
    if (node?.block_id !== undefined) {
      const block = blocks.get(node.block_id);
      if (block?.creator_name === TERMINAL && !live.has(block.block_id)) return pane(block, win, sessionId, live);
      return placeholder(
        block === undefined
          ? "This pane is missing from Rex's answer."
          : `WeTTY can't show this kind of pane (${block.creator_name ?? block.flavor ?? 'unknown'}). It is still open in Rex.`,
      );
    }
    const split = node?.split;
    if (
      split?.before === undefined ||
      split.after === undefined ||
      !['horizontal', 'vertical'].includes(split.direction)
    ) {
      return placeholder("WeTTY can't show this layout. Its panes are still open in Rex.");
    }
    // By its own id where it has one, so it stays the same when the layout around it changes.
    const ownKey = `${win.window_id}/${split.split_id ?? ''}`;
    const splitKey = split.split_id === undefined || used.has(ownKey) ? `${key}/split` : ownKey;
    used.add(splitKey);
    const known = splits.get(splitKey) ?? { element: element('div', 'workspace-split'), divider: createDivider(hold) };
    splits.set(splitKey, known);
    known.element.dataset.direction = split.direction;
    const before = layout(split.before, blocks, win, sessionId, `${splitKey}/before`, live, used);
    const after = layout(split.after, blocks, win, sessionId, `${splitKey}/after`, live, used);
    const beforeId = firstBlock(split.before);
    const afterId = firstBlock(split.after);
    known.divider.update({
      before,
      after,
      direction: split.direction,
      ratio: clampRatio(split.ratio),
      resize:
        beforeId === undefined || afterId === undefined
          ? undefined
          : (ratio) => {
              act({
                type: 'resize_pane',
                before_block_id: beforeId,
                after_block_id: afterId,
                direction: split.direction,
                ratio,
              });
            },
    });
    children(known.element, [before, known.divider.element, after]);
    return known.element;
  }

  function panel(win: RexWindow, view: SessionView, live: Set<string>, used: Set<string>): HTMLElement {
    const node = panels.get(win.window_id) ?? element('section', 'workspace-window');
    panels.set(win.window_id, node);
    node.dataset.windowId = win.window_id;
    node.hidden = view.active_window_id !== win.window_id;
    const layers = (win.layers ?? []).map((layer, index) => {
      if (layer.kind !== 'tiled') {
        return placeholder(`WeTTY can't show ${layer.kind || 'unknown'} panes. They are still open in Rex.`);
      }
      const content = layout(
        layer.layout ?? undefined,
        new Map((layer.blocks ?? []).map((block) => [block.block_id, block])),
        win,
        view.session_id,
        `${win.window_id}/${layer.layer_id ?? String(index)}`,
        live,
        used,
      );
      // It may still have its share of a split that is gone.
      content.style.flex = '';
      return content;
    });
    children(node, layers.length > 0 ? layers : [placeholder('This tab has no panes.')]);
    node.classList.toggle('has-zoom', node.querySelector('.workspace-pane.zoomed') !== null);
    node.classList.toggle('single', node.querySelectorAll('.workspace-pane').length === 1);
    return node;
  }

  return {
    element: root,
    render(view): void {
      current = view;
      const focused = document.activeElement as HTMLElement | null;
      const live = new Set<string>();
      const used = new Set<string>();
      const windows = view.windows ?? [];
      const wanted = windows.map((win, index) => {
        const node = panel(win, view, live, used);
        node.setAttribute('aria-label', tabTitle(win, index));
        return node;
      });
      registry.retain(live);
      for (const id of paneNodes.keys()) if (!live.has(id)) paneNodes.delete(id);
      for (const id of splits.keys()) if (!used.has(id)) splits.delete(id);
      const kept = new Set(windows.map((win) => win.window_id));
      for (const id of panels.keys()) if (!kept.has(id)) panels.delete(id);
      children(root, wanted.length > 0 ? wanted : [noTabs]);
      // Moving a node in the document takes the focus from it.
      if (focused !== document.activeElement && focused !== null && root.contains(focused)) focused.focus();
      const active = activeWindow();
      registry.activate(active?.focused_block_id);
      for (const layer of active?.layers ?? []) {
        for (const block of layer.blocks ?? []) registry.find(block.block_id)?.fit();
      }
    },
    clear(shown): void {
      registry.dispose();
      paneNodes.clear();
      splits.clear();
      panels.clear();
      current = undefined;
      root.replaceChildren(shown);
    },
  };
}
