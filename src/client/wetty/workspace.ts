import { AuthenticationRequired, type VisitAuth } from './auth';
import { responseError } from './errors';

export interface RexBlock {
  block_id: string;
  label?: string;
  creator_name?: string;
  flavor?: string;
}

export interface RexLayout {
  rect?: [number, number, number, number];
  block_id?: string;
  split?: {
    split_id?: string;
    direction: 'horizontal' | 'vertical';
    ratio: number;
    before?: RexLayout;
    after?: RexLayout;
  };
}

export interface RexLayer {
  layer_id?: string;
  kind: string;
  state?: string;
  layout?: RexLayout | null;
  blocks?: RexBlock[] | null;
}

export interface RexWindow {
  window_id: string;
  label?: string;
  focused_block_id?: string;
  zoomed_block_id?: string;
  tiled_zoomed_block_id?: string;
  layers?: RexLayer[] | null;
}

export interface SessionView {
  session_id: string;
  label?: string;
  revision: number;
  active_window_id?: string;
  windows?: RexWindow[] | null;
}

interface SessionSummary {
  session_id: string;
  label?: string;
}
interface SessionList {
  sessions: SessionSummary[];
  active_session_id?: string;
}
type Action =
  | { type: 'new_window'; label?: string }
  | { type: 'set_label'; label: string }
  | { type: 'set_window_label'; window_id: string; label: string }
  | { type: 'close_window' | 'focus_window'; window_id: string }
  | { type: 'new_split'; block_id: string; direction: 'horizontal' | 'vertical' }
  | { type: 'close_block' | 'focus_block'; block_id: string }
  | { type: 'move_window'; window_id: string; before_window_id?: string }
  | {
      type: 'resize_pane';
      before_block_id: string;
      after_block_id: string;
      direction: 'horizontal' | 'vertical';
      ratio: number;
    };

export interface WorkspacePane {
  element: HTMLElement;
  activate(active: boolean): void;
  fit(): void;
  /** Reattach a disconnected block without changing the authoritative layout. */
  reconnect?(): void;
  dispose(): void;
}

export type PaneFactory = (container: HTMLElement, sessionId: string, blockId: string) => WorkspacePane;

/** Stable keyed pane ownership, independent of view/layout wrapper lifetimes. */
export function createPaneRegistry(create: PaneFactory) {
  const panes = new Map<string, WorkspacePane>();
  return {
    get(id: string, sessionId: string, container: HTMLElement): WorkspacePane {
      let pane = panes.get(id);
      if (pane === undefined) {
        pane = create(container, sessionId, id);
        panes.set(id, pane);
      }
      return pane;
    },
    find(id: string): WorkspacePane | undefined {
      return panes.get(id);
    },
    reconnect(): void {
      for (const pane of panes.values()) pane.reconnect?.();
    },
    retain(ids: Set<string>): void {
      for (const [id, pane] of panes) {
        if (!ids.has(id)) {
          pane.dispose();
          panes.delete(id);
        }
      }
    },
    activate(id?: string): void {
      // Release shared configuration before the next pane acquires it.
      for (const [key, pane] of panes) if (key !== id) pane.activate(false);
      if (id !== undefined) panes.get(id)?.activate(true);
    },
    dispose(): void {
      for (const pane of panes.values()) pane.dispose();
      panes.clear();
    },
  };
}

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function button(text: string, action: () => void): HTMLButtonElement {
  const node = element('button', 'workspace-button', text);
  node.type = 'button';
  node.addEventListener('click', action);
  return node;
}

function ratioInput(): HTMLInputElement {
  const input = element('input', 'workspace-ratio');
  input.type = 'range';
  input.min = '5';
  input.max = '95';
  input.step = '5';
  return input;
}

/** Reorder children only when necessary, keeping terminal DOM intact on polls. */
function children(parent: HTMLElement, next: HTMLElement[]): void {
  const wanted = new Set(next);
  for (const child of Array.from(parent.children)) if (!wanted.has(child as HTMLElement)) child.remove();
  next.forEach((child, index) => {
    if (parent.children[index] !== child) parent.insertBefore(child, parent.children[index] ?? null);
  });
}

function firstBlock(layout?: RexLayout): string | undefined {
  return (
    layout?.block_id ??
    (layout?.split === undefined ? undefined : (firstBlock(layout.split.before) ?? firstBlock(layout.split.after)))
  );
}

export function mountWorkspace(root: HTMLElement, auth: VisitAuth, createPane: PaneFactory): { dispose(): void } {
  const registry = createPaneRegistry(createPane);
  const paneNodes = new Map<string, HTMLElement>();
  const layouts = new Map<string, HTMLElement>();
  const panels = new Map<string, HTMLElement>();
  const tabNodes = new Map<string, HTMLButtonElement>();
  const toolbar = element('div', 'workspace-toolbar');
  const selector = element('select', 'workspace-selector');
  selector.setAttribute('aria-label', 'Session');
  const tabs = element('div', 'workspace-tabs');
  tabs.setAttribute('role', 'tablist');
  tabs.setAttribute('aria-label', 'Terminal windows');
  const actions = element('div', 'workspace-toolbar');
  const content = element('div', 'workspace-content');
  const status = element('p', 'workspace-status', 'Loading sessions…');
  status.setAttribute('role', 'status');
  const empty = element('p', 'workspace-empty', 'No sessions. Create a session to start.');
  const shell = element('section', 'workspace');
  shell.setAttribute('aria-label', 'Rex terminal workspace');
  shell.append(toolbar, tabs, actions, status, content);
  root.replaceChildren(shell);
  let panelSequence = 0;
  let disposed = false;
  const isDisposed = (): boolean => disposed;
  let selected: string | undefined;
  let view: SessionView | undefined;
  let generation = 0;
  let polling = false;
  let mutating = false;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function report(error: unknown): void {
    if (isDisposed() || error instanceof AuthenticationRequired) return;
    status.textContent =
      error instanceof Error ? error.message : 'Workspace unavailable. Check your connection and retry.';
  }

  async function json<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await auth.request(path, init);
    if (!response.ok) {
      throw await responseError(
        response,
        'Cannot load or update the workspace. Refresh and try again; if this continues, ask the administrator to check Rex and the server logs.',
      );
    }
    return (await response.json()) as T;
  }

  const sessionPath = (id: string): string => `/workspace/${encodeURIComponent(id)}`;

  function clearView(): void {
    registry.dispose();
    paneNodes.clear();
    layouts.clear();
    panels.clear();
    tabNodes.clear();
    tabs.replaceChildren();
    content.replaceChildren(empty);
    view = undefined;
    updateActions();
  }

  function choose(id?: string): void {
    if (id === selected) return;
    generation += 1;
    selected = id;
    clearView();
    empty.textContent = id === undefined ? 'No sessions. Create a session to start.' : 'Loading session…';
    selector.value = id ?? '';
    void refresh().catch(report);
  }

  async function updateList(): Promise<void> {
    const stamp = generation;
    const list = await json<SessionList>('/workspace');
    if (isDisposed() || stamp !== generation) return;
    const options = list.sessions.map((session) => {
      const option = element('option', '', session.label?.trim() ? session.label : session.session_id);
      option.value = session.session_id;
      return option;
    });
    const focused = document.activeElement === selector;
    selector.replaceChildren(...options);
    if (selected !== undefined && !list.sessions.some((session) => session.session_id === selected)) {
      choose(undefined);
    }
    if (selected === undefined && list.sessions.length > 0) {
      const preferred = list.sessions.some((session) => session.session_id === list.active_session_id)
        ? list.active_session_id
        : list.sessions[0].session_id;
      choose(preferred);
    }
    selector.value = selected ?? '';
    if (focused) selector.focus();
    if (selected === undefined) {
      empty.textContent = 'No sessions. Create a session to start.';
      status.textContent = '';
      content.replaceChildren(empty);
    }
    updateActions();
  }

  async function refresh(): Promise<void> {
    const id = selected;
    const stamp = generation;
    if (id === undefined) return;
    const next = await json<SessionView>(sessionPath(id));
    if (isDisposed() || stamp !== generation || mutating) return;
    reconcile(next);
    status.textContent = '';
  }

  async function action(value: Action): Promise<void> {
    const id = selected;
    if (id === undefined || mutating || isDisposed()) return;
    const stamp = generation;
    mutating = true;
    status.textContent = 'Updating workspace…';
    updateActions();
    try {
      const next = await json<SessionView>(sessionPath(id), {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(value),
      });
      if (isDisposed() || stamp !== generation) return;
      reconcile(next);
      status.textContent = '';
      if (value.type === 'set_label') await updateList();
    } catch (error) {
      report(error);
    } finally {
      mutating = false;
      if (!isDisposed()) updateActions();
    }
  }

  function perform(value: Action): void {
    void action(value);
  }

  async function newSession(): Promise<void> {
    if (mutating) return;
    mutating = true;
    updateActions();
    status.textContent = 'Creating session…';
    try {
      const next = await json<SessionView>('/workspace', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: '{}',
      });
      if (isDisposed()) return;
      generation += 1;
      selected = next.session_id;
      clearView();
      reconcile(next);
      await updateList();
      status.textContent = '';
    } catch (error) {
      report(error);
    } finally {
      mutating = false;
      if (!isDisposed()) updateActions();
    }
  }

  async function deleteSession(): Promise<void> {
    const id = selected;
    if (id === undefined || mutating || !window.confirm('Delete this session and close all its remote panes?')) return;
    mutating = true;
    updateActions();
    try {
      const response = await auth.request(sessionPath(id), { method: 'DELETE' });
      if (response.status !== 204) {
        throw await responseError(response, 'Cannot delete the session. Refresh and try again.');
      }
      if (isDisposed()) return;
      choose(undefined);
      await updateList();
    } catch (error) {
      report(error);
    } finally {
      mutating = false;
      if (!isDisposed()) updateActions();
    }
  }

  function renameSession(): void {
    const label = window.prompt('Session label', view?.label ?? '');
    if (label !== null) perform({ type: 'set_label', label });
  }

  const create = button('New session', () => {
    void newSession();
  });
  const rename = button('Rename session', renameSession);
  const remove = button('Delete session', () => {
    void deleteSession();
  });
  const retry = button('Refresh', () => {
    void poll().then(() => {
      registry.reconnect();
    });
  });
  toolbar.append(element('span', 'workspace-label', 'Session'), selector, create, rename, remove, retry);
  selector.addEventListener('change', () => {
    choose(selector.value || undefined);
  });

  const newWindow = button('New tab', () => {
    perform({ type: 'new_window' });
  });
  const renameWindow = button('Rename tab', () => {
    const current = activeWindow();
    if (current === undefined) return;
    const label = window.prompt('Tab label', current.label ?? '');
    if (label !== null) perform({ type: 'set_window_label', window_id: current.window_id, label });
  });
  const closeWindow = button('Close tab', () => {
    const current = activeWindow();
    if (current !== undefined && window.confirm('Close this tab and all its remote panes?')) {
      perform({ type: 'close_window', window_id: current.window_id });
    }
  });

  function move(delta: number): void {
    const windows = view?.windows ?? [];
    const index = windows.findIndex((item) => item.window_id === view?.active_window_id);
    if (index < 0 || index + delta < 0 || index + delta >= windows.length) return;
    perform({
      type: 'move_window',
      window_id: windows[index].window_id,
      before_window_id: delta < 0 ? windows[index - 1].window_id : windows[index + 2]?.window_id,
    });
  }

  const left = button('Move tab left', () => {
    move(-1);
  });
  const right = button('Move tab right', () => {
    move(1);
  });
  actions.append(newWindow, renameWindow, closeWindow, left, right);

  function activeWindow(): RexWindow | undefined {
    return view?.windows?.find((item) => item.window_id === view?.active_window_id);
  }

  function updateActions(): void {
    const current = activeWindow();
    const windows = view?.windows ?? [];
    const index = windows.findIndex((item) => item === current);
    create.disabled = mutating;
    selector.disabled = mutating;
    rename.disabled = selected === undefined || mutating;
    remove.disabled = selected === undefined || mutating;
    newWindow.disabled = selected === undefined || mutating;
    renameWindow.disabled = current === undefined || mutating;
    closeWindow.disabled = current === undefined || mutating;
    left.disabled = index <= 0 || mutating;
    right.disabled = index < 0 || index >= windows.length - 1 || mutating;
  }

  function pane(block: RexBlock, win: RexWindow, live: Set<string>): HTMLElement {
    const id = block.block_id;
    live.add(id);
    let node = paneNodes.get(id);
    if (node === undefined) {
      node = element('section', 'workspace-pane');
      node.dataset.blockId = id;
      node.setAttribute('aria-label', block.label?.trim() ? block.label : 'Terminal pane');
      const heading = element('div', 'workspace-pane-toolbar');
      const label = element('span', 'workspace-pane-label', block.label?.trim() ? block.label : 'Terminal');
      const terminalContainer = element('div', 'workspace-terminal');
      heading.append(
        label,
        button('Split left/right', () => {
          perform({ type: 'new_split', block_id: id, direction: 'horizontal' });
        }),
        button('Split top/bottom', () => {
          perform({ type: 'new_split', block_id: id, direction: 'vertical' });
        }),
        button('Close pane', () => {
          if (window.confirm('Close this remote pane?')) perform({ type: 'close_block', block_id: id });
        }),
      );
      node.append(heading, terminalContainer);
      const focus = (event: Event): void => {
        registry.activate(id);
        // A button makes a request of its own, which one to focus the pane would block.
        if ((event.target as Element).closest('button') !== null) return;
        if (activeWindow()?.focused_block_id !== id) perform({ type: 'focus_block', block_id: id });
      };
      node.addEventListener('focusin', focus);
      node.addEventListener('pointerdown', focus);
      paneNodes.set(id, node);
      registry.get(id, selected ?? '', terminalContainer);
    }
    const label = node.querySelector('.workspace-pane-label');
    if (label !== null) label.textContent = block.label?.trim() ? block.label : 'Terminal';
    node.classList.toggle('focused', win.focused_block_id === id);
    return node;
  }

  function layout(
    node: RexLayout | undefined,
    blocks: Map<string, RexBlock>,
    win: RexWindow,
    key: string,
    live: Set<string>,
    used: Set<string>,
  ): HTMLElement {
    if (node?.block_id !== undefined) {
      const block = blocks.get(node.block_id);
      if (block?.creator_name === 'com.superlogical.terminal' && !live.has(block.block_id)) {
        return pane(block, win, live);
      }
      return element(
        'p',
        'workspace-placeholder',
        block === undefined
          ? 'Missing block in server view.'
          : `Unsupported block: ${block.creator_name ?? block.flavor ?? 'unknown'}`,
      );
    }
    const split = node?.split;
    if (
      split?.before === undefined ||
      split.after === undefined ||
      !['horizontal', 'vertical'].includes(split.direction)
    ) {
      return element('p', 'workspace-placeholder', 'Empty or unsupported layout. No remote panes were changed.');
    }
    // By its own id where it has one, so it stays the same when the layout around it changes.
    const ownKey = `${win.window_id}/${split.split_id ?? ''}`;
    const splitKey = split.split_id === undefined || used.has(ownKey) ? `${key}/split` : ownKey;
    used.add(splitKey);
    let wrapper = layouts.get(splitKey);
    if (wrapper === undefined) {
      wrapper = element('div', 'workspace-split');
      layouts.set(splitKey, wrapper);
    }
    wrapper.dataset.direction = split.direction;
    const before = layout(split.before, blocks, win, `${splitKey}/before`, live, used);
    const after = layout(split.after, blocks, win, `${splitKey}/after`, live, used);
    const ratio = Number.isFinite(split.ratio) ? Math.min(0.95, Math.max(0.05, split.ratio)) : 0.5;
    before.style.flex = `${String(ratio)} 1 0`;
    after.style.flex = `${String(1 - ratio)} 1 0`;
    let divider = wrapper.querySelector<HTMLElement>(':scope > .workspace-divider');
    if (divider === null) {
      divider = element('label', 'workspace-divider');
      divider.append(element('span', 'workspace-ratio-label'), ratioInput());
    }
    const beforeId = firstBlock(split.before);
    const afterId = firstBlock(split.after);
    const percent = String(Math.round(ratio * 100));
    const label = divider.querySelector('.workspace-ratio-label');
    if (label !== null) label.textContent = `${percent}%`;
    // The same input each time, so the keyboard stays on it from one step to the next.
    const input = divider.querySelector<HTMLInputElement>('.workspace-ratio') ?? ratioInput();
    input.value = percent;
    input.setAttribute('aria-label', `Resize ${split.direction} split`);
    input.disabled = beforeId === undefined || afterId === undefined;
    input.onchange = () => {
      if (beforeId === undefined || afterId === undefined) return;
      perform({
        type: 'resize_pane',
        before_block_id: beforeId,
        after_block_id: afterId,
        direction: split.direction,
        ratio: Number(input.value) / 100,
      });
    };
    children(wrapper, [before, divider, after]);
    return wrapper;
  }

  function bindTabKeys(tab: HTMLButtonElement, windowId: string): void {
    tab.addEventListener('keydown', (event) => {
      const current = view?.windows ?? [];
      const position = current.findIndex((item) => item.window_id === windowId);
      if (current.length === 0) return;
      let target: number;
      switch (event.key) {
        case 'Home':
          target = 0;
          break;
        case 'End':
          target = current.length - 1;
          break;
        case 'ArrowLeft':
          target = (position + current.length - 1) % current.length;
          break;
        case 'ArrowRight':
          target = (position + 1) % current.length;
          break;
        default:
          return;
      }
      event.preventDefault();
      tabNodes.get(current[target].window_id)?.focus();
      perform({ type: 'focus_window', window_id: current[target].window_id });
    });
  }

  function reconcile(next: SessionView): void {
    if (next.session_id !== selected || !Number.isFinite(next.revision)) throw new Error('Invalid session view');
    if (view !== undefined && next.revision <= view.revision) return;
    view = next;
    const slider = document.activeElement?.closest<HTMLElement>('.workspace-ratio');
    const live = new Set<string>();
    const used = new Set<string>();
    const wantedPanels: HTMLElement[] = [];
    const wantedTabs: HTMLElement[] = [];
    const windows = next.windows ?? [];
    for (const [index, win] of windows.entries()) {
      let panel = panels.get(win.window_id);
      if (panel === undefined) {
        panel = element('div', 'workspace-window');
        panel.id = `wetty-panel-${String(panelSequence)}`;
        panelSequence += 1;
        panel.setAttribute('role', 'tabpanel');
        panels.set(win.window_id, panel);
      }
      let tab = tabNodes.get(win.window_id);
      if (tab === undefined) {
        tab = button('', () => {
          perform({ type: 'focus_window', window_id: win.window_id });
        });
        tab.id = `${panel.id}-tab`;
        tab.setAttribute('role', 'tab');
        tab.setAttribute('aria-controls', panel.id);
        bindTabKeys(tab, win.window_id);
        tabNodes.set(win.window_id, tab);
      }
      const active = next.active_window_id === win.window_id;
      panel.hidden = !active;
      panel.setAttribute('aria-labelledby', tab.id);
      tab.textContent = win.label?.trim() ? win.label : `Tab ${String(index + 1)}`;
      tab.setAttribute('aria-selected', String(active));
      tab.tabIndex = active ? 0 : -1;
      const layerNodes: HTMLElement[] = [];
      for (const [layerIndex, layer] of (win.layers ?? []).entries()) {
        if (layer.kind !== 'tiled') {
          layerNodes.push(
            element(
              'p',
              'workspace-placeholder',
              `Unsupported ${layer.kind || 'unknown'} layer${layer.state ? ` (${layer.state})` : ''}. Remote blocks are unchanged.`,
            ),
          );
        } else {
          const blocks = new Map((layer.blocks ?? []).map((block) => [block.block_id, block]));
          layerNodes.push(
            layout(
              layer.layout ?? undefined,
              blocks,
              win,
              `${win.window_id}/${layer.layer_id ?? String(layerIndex)}`,
              live,
              used,
            ),
          );
        }
      }
      if (layerNodes.length === 0) layerNodes.push(element('p', 'workspace-empty', 'This tab has no panes.'));
      if (win.zoomed_block_id !== undefined || win.tiled_zoomed_block_id !== undefined) {
        layerNodes.push(
          element('p', 'workspace-placeholder', 'Remote zoom is active; showing the underlying tiled layout.'),
        );
      }
      children(panel, layerNodes);
      wantedPanels.push(panel);
      wantedTabs.push(tab);
    }
    registry.retain(live);
    for (const id of paneNodes.keys()) if (!live.has(id)) paneNodes.delete(id);
    for (const id of layouts.keys()) if (!used.has(id)) layouts.delete(id);
    const windowIds = new Set(windows.map((win) => win.window_id));
    for (const id of panels.keys()) {
      if (!windowIds.has(id)) {
        panels.delete(id);
        tabNodes.delete(id);
      }
    }
    children(tabs, wantedTabs);
    if (wantedPanels.length === 0) {
      empty.textContent = 'No tabs. Create a tab to start.';
      wantedPanels.push(empty);
    }
    children(content, wantedPanels);
    // Moving a node in the document takes the focus from it.
    if (slider?.isConnected === true && document.activeElement !== slider) slider.focus();
    registry.activate(activeWindow()?.focused_block_id);
    for (const layer of activeWindow()?.layers ?? []) {
      for (const block of layer.blocks ?? []) registry.find(block.block_id)?.fit();
    }
    updateActions();
  }

  async function poll(): Promise<void> {
    if (isDisposed() || polling) return;
    if (mutating) {
      clearTimeout(timer);
      timer = setTimeout(() => {
        void poll();
      }, 2000);
      return;
    }
    polling = true;
    clearTimeout(timer);
    try {
      await updateList();
      await refresh();
    } catch (error) {
      report(error);
    } finally {
      polling = false;
      if (!isDisposed()) {
        timer = setTimeout(() => {
          void poll();
        }, 2000);
      }
    }
  }

  clearView();
  void poll();
  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      generation += 1;
      clearTimeout(timer);
      registry.dispose();
      shell.remove();
    },
  };
}
