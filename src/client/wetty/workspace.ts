import { AuthenticationRequired, type VisitAuth } from './auth';
import { element, notice } from './dom';
import { responseError } from './errors';
import { paneName, sessionName, tabName, type Name } from './workspace/names';
import { createPaneRegistry, type PaneFactory } from './workspace/registry';
import { createSidebar, type SidebarSession } from './workspace/sidebar';
import { createStage } from './workspace/stage';
import { createToast } from './workspace/toast';
import {
  labelOr,
  type Action,
  type PaneSummary,
  type RexBlock,
  type RexWindow,
  type SessionList,
  type SessionSummary,
  type SessionView,
} from './workspace/types';

export { createPaneRegistry, type PaneFactory, type WorkspacePane } from './workspace/registry';
export type { SessionView } from './workspace/types';

const POLL = 2000;
const ERROR_LASTS = 10_000;
/** Rex keeps what was closed for about a minute. */
const UNDO_LASTS = 30_000;

/** Actions after which the visitor goes on typing in the terminal. */
const TAKES_KEYBOARD: ReadonlySet<Action['type']> = new Set([
  'new_window',
  'focus_window',
  'new_split',
  'zoom_block',
  'close_block',
  'close_window',
]);

/** Actions that change what the list of sessions says of the open one. */
const RENAMES: ReadonlySet<Action['type']> = new Set(['new_window', 'new_split', 'set_label']);

export interface WorkspaceOptions {
  /** Whose sessions these are. */
  account?: string;
  /** The page's sidebar, which gets the tree of sessions and tabs. */
  sidebar: HTMLElement;
}

const blocksOf = (win: RexWindow): RexBlock[] => (win.layers ?? []).flatMap((layer) => layer.blocks ?? []);

const focusedOf = <T extends { block_id: string }>(blocks: T[], id: string | null | undefined): T | undefined =>
  blocks.find((block) => block.block_id === id) ?? (blocks.length > 0 ? blocks[0] : undefined);

export function mountWorkspace(
  root: HTMLElement,
  auth: VisitAuth,
  createPane: PaneFactory,
  { account = 'Sessions', sidebar: aside }: WorkspaceOptions,
): { dispose(): void } {
  /** What runs in each pane, as of the last list of sessions. */
  let summaries = new Map<string, PaneSummary>();
  const toast = createToast();
  let disposed = false;
  const isDisposed = (): boolean => disposed;
  let sessions: SessionSummary[] = [];
  let listed = false;
  let selected: string | undefined;
  let view: SessionView | undefined;
  let generation = 0;
  let polling = false;
  let offline = false;
  let pending = 0;
  let queue: Promise<void> = Promise.resolve();
  let held = false;
  let creating = false;
  // One failure stops the automatic session; the visitor can still ask for it.
  let createFailed = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const registry = createPaneRegistry(createPane);

  const loading = element('p', 'workspace-loading', 'Loading…');
  const createButton = element('button', '', 'New session');
  createButton.type = 'button';
  createButton.addEventListener('click', () => {
    void newSession();
  });
  const noSession = notice('div', createButton);
  noSession.show('No session', 'Start a session to open a terminal.');
  const tabButton = element('button', '', 'New tab');
  tabButton.type = 'button';
  tabButton.addEventListener('click', () => {
    if (selected !== undefined) perform(selected, { type: 'new_window' });
  });
  const noTabs = notice('div', tabButton);
  noTabs.show('No tabs', 'Every tab in this session is closed. Open one to start a shell.');

  const nameOf = (block: RexBlock): Name => paneName(summaries.get(block.block_id), block.label);
  const tabTitle = (win: RexWindow, index: number): Name => {
    const block = focusedOf(blocksOf(win), win.focused_block_id);
    return tabName(win.label, block && nameOf(block), index);
  };
  const stage = createStage({
    registry,
    act: (action) => {
      if (selected !== undefined) perform(selected, action);
    },
    hold: (value) => {
      held = value;
    },
    paneTitle: (block) => nameOf(block).label,
    tabTitle: (win, index) => tabTitle(win, index).label,
    noTabs: noTabs.element,
  });
  const sidebar = createSidebar(
    {
      selectSession: choose,
      newSession: () => {
        void newSession();
      },
      renameSession: (id, label) => {
        perform(id, { type: 'set_label', label });
      },
      deleteSession: (id) => {
        void deleteSession(id);
      },
      newTab: () => {
        if (selected !== undefined) perform(selected, { type: 'new_window' });
      },
      selectTab: (sessionId, id) => {
        if (sessionId === selected && id === view?.active_window_id) focusTerminal();
        else perform(sessionId, { type: 'focus_window', window_id: id });
      },
      renameTab: (sessionId, id, label) => {
        perform(sessionId, { type: 'set_window_label', window_id: id, label });
      },
      closeTab: (sessionId, id) => {
        perform(sessionId, { type: 'close_window', window_id: id });
      },
      moveTab: (sessionId, id, before) => {
        perform(sessionId, { type: 'move_window', window_id: id, before_window_id: before });
      },
    },
    account,
    aside,
  );
  const main = element('div', 'workspace');
  main.append(stage.element, toast.element);
  root.replaceChildren(main);

  function message(error: unknown): string | undefined {
    if (isDisposed() || error instanceof AuthenticationRequired) return undefined;
    return error instanceof Error ? error.message : 'Workspace unavailable. Check your connection and retry.';
  }

  async function json<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await auth.request(path, init);
    if (!response.ok) {
      throw await responseError(
        response,
        'Cannot load or update the workspace. If this continues, ask the administrator to check Rex and the server logs.',
      );
    }
    return (await response.json()) as T;
  }

  const sessionPath = (id: string): string => `/workspace/${encodeURIComponent(id)}`;

  const post = async (path: string, body: object): Promise<SessionView> =>
    json<SessionView>(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });

  function updateSidebar(): void {
    sidebar.update({ sessions: sessions.map(sidebarSession), selected, creating });
    createButton.disabled = creating;
  }

  function sidebarSession(session: SessionSummary): SidebarSession {
    const id = session.session_id;
    const listedTabs = session.tabs ?? [];
    const folders = listedTabs.map((tab) => focusedOf(tab.panes ?? [], tab.focused_block_id)?.folder);
    // The open session's own view is newer than the list.
    if (view?.session_id === id) {
      const unnamed = session.unnamed === true && view.label === session.label;
      return {
        id,
        ...sessionName(labelOr(view.label, session.label ?? ''), unnamed, folders),
        activeTab: view.active_window_id,
        tabs: (view.windows ?? []).map((win, index) => ({
          id: win.window_id,
          panes: blocksOf(win).length,
          ...tabTitle(win, index),
        })),
      };
    }
    return {
      id,
      ...sessionName(session.label, session.unnamed === true, folders),
      activeTab: listedTabs.find((tab) => tab.active)?.window_id,
      tabs: listedTabs.map((tab, index) => {
        const pane = focusedOf(tab.panes ?? [], tab.focused_block_id);
        return {
          id: tab.window_id,
          panes: tab.panes?.length ?? 1,
          ...tabName(tab.label, pane && paneName(pane, pane.label), index),
        };
      }),
    };
  }

  /** Lets go of the open session, and shows `placeholder` until another view arrives. */
  function leave(id: string | undefined, placeholder: HTMLElement): void {
    generation += 1;
    selected = id;
    view = undefined;
    stage.clear(placeholder);
    updateSidebar();
  }

  function choose(id: string): void {
    if (id === selected) return;
    leave(id, loading);
    void refresh().catch(reportAction);
  }

  function render(next: SessionView): void {
    view = next;
    stage.render(next);
    updateSidebar();
  }

  /** Shows a view the server sent, unless it is older than the one on show. */
  function reconcile(next: SessionView): void {
    if (next.session_id !== selected || !Number.isFinite(next.revision)) throw new Error('Invalid session view');
    if (view !== undefined && next.revision <= view.revision) return;
    render(next);
  }

  function open(next: SessionView): void {
    if (next.session_id !== selected) leave(next.session_id, loading);
    // Even at the same revision, so what a failed request left behind goes.
    else generation += 1;
    if (!sessions.some((session) => session.session_id === next.session_id)) {
      sessions = [...sessions, { session_id: next.session_id, label: next.label }];
    }
    reconcile(next);
  }

  function focusTerminal(): void {
    const win = view?.windows?.find((item) => item.window_id === view?.active_window_id);
    if (win?.focused_block_id !== undefined) registry.find(win.focused_block_id)?.focus?.();
  }

  function reportAction(error: unknown): void {
    const text = message(error);
    if (text !== undefined) toast.show(text, { lasts: ERROR_LASTS });
  }

  /** Runs one change after another, in the order they were asked for. */
  async function mutate(change: () => Promise<void>): Promise<void> {
    pending += 1;
    const run = queue.then(async () => {
      try {
        if (!isDisposed()) await change();
      } catch (error) {
        reportAction(error);
        // Puts back a split that was dragged.
        if (!isDisposed() && view !== undefined) render(view);
      } finally {
        pending -= 1;
      }
    });
    queue = run;
    await run;
  }

  /** Whether what an action closes is still there: a second click on a close button may find it gone. */
  function stillOpen(sessionId: string, action: Action): boolean {
    if (view?.session_id !== sessionId) return true;
    if (action.type === 'close_window') return view.windows?.some((w) => w.window_id === action.window_id) ?? false;
    if (action.type === 'close_block') {
      return (view.windows ?? []).flatMap(blocksOf).some((block) => block.block_id === action.block_id);
    }
    return true;
  }

  function closedName(sessionId: string, action: Action): string | undefined {
    if (action.type === 'close_block') return 'the pane';
    if (action.type !== 'close_window') return undefined;
    const session = sessions.map(sidebarSession).find((item) => item.id === sessionId);
    return `“${session?.tabs.find((tab) => tab.id === action.window_id)?.label ?? 'the tab'}”`;
  }

  function offerUndo(what: string): void {
    toast.show(what, { action: { label: 'Undo', run: undo }, lasts: UNDO_LASTS });
  }

  function perform(id: string, action: Action): void {
    void mutate(async () => {
      if (!stillOpen(id, action)) return;
      const closed = closedName(id, action);
      const opens = action.type === 'focus_window' || action.type === 'new_window';
      const next = await post(sessionPath(id), action);
      if (isDisposed()) return;
      if (opens || id === selected) open(next);
      if (closed !== undefined) offerUndo(`Closed ${closed}`);
      if (id !== selected || RENAMES.has(action.type)) await updateList();
      if (id === selected && TAKES_KEYBOARD.has(action.type)) focusTerminal();
    });
  }

  function undo(): void {
    void mutate(async () => {
      const response = await auth.request('/workspace/undo', { method: 'POST' });
      if (response.status === 404) throw new Error('Rex no longer has it, so it can’t be reopened.');
      if (!response.ok) throw await responseError(response, 'Cannot reopen it. Try again.');
      const next = (await response.json()) as SessionView;
      if (isDisposed()) return;
      open(next);
      await updateList();
      focusTerminal();
    });
  }

  async function newSession(): Promise<void> {
    if (creating) return;
    creating = true;
    updateSidebar();
    await mutate(async () => {
      createFailed = true;
      const next = await post('/workspace', {});
      createFailed = false;
      if (isDisposed()) return;
      open(next);
      await updateList();
      focusTerminal();
    });
    creating = false;
    if (isDisposed()) return;
    if (createFailed && sessions.length === 0) stage.clear(noSession.element);
    updateSidebar();
  }

  async function deleteSession(id: string): Promise<void> {
    await mutate(async () => {
      const session = sessions.find((item) => item.session_id === id);
      if (session === undefined) return;
      const name = sidebarSession(session).label;
      const response = await auth.request(sessionPath(id), { method: 'DELETE' });
      if (response.status !== 204) throw await responseError(response, 'Cannot delete the session. Try again.');
      if (isDisposed()) return;
      sessions = sessions.filter((item) => item !== session);
      if (id === selected) leave(undefined, loading);
      generation += 1;
      updateSidebar();
      offerUndo(`Deleted “${name}”`);
      await updateList();
    });
    await ensureSession();
  }

  /** There is always a session to type in: the first visit, and deleting the last one, start one. */
  async function ensureSession(): Promise<void> {
    if (isDisposed() || sessions.length > 0 || createFailed || pending > 0 || !listed) return;
    await newSession();
  }

  async function updateList(): Promise<void> {
    const stamp = generation;
    const list = await json<SessionList>('/workspace');
    if (isDisposed() || stamp !== generation) return;
    listed = true;
    sessions = list.sessions;
    const panes = sessions.flatMap((session) => session.tabs ?? []).flatMap((tab) => tab.panes ?? []);
    const renamed = panes.some((pane) => JSON.stringify(pane) !== JSON.stringify(summaries.get(pane.block_id)));
    summaries = new Map(panes.map((pane) => [pane.block_id, pane]));
    if (renamed && view !== undefined && !held) stage.render(view);
    const known = (id?: string | null): boolean => sessions.some((session) => session.session_id === id);
    if (selected !== undefined && !known(selected)) leave(undefined, loading);
    if (selected === undefined && sessions.length > 0) {
      choose(known(list.active_session_id) ? (list.active_session_id ?? '') : sessions[0].session_id);
    } else {
      updateSidebar();
    }
  }

  async function refresh(): Promise<void> {
    const id = selected;
    const stamp = generation;
    if (id === undefined) return;
    const next = await json<SessionView>(sessionPath(id));
    if (isDisposed() || stamp !== generation || held) return;
    reconcile(next);
  }

  async function poll(): Promise<void> {
    if (isDisposed() || polling) return;
    polling = true;
    clearTimeout(timer);
    try {
      if (pending === 0 && !held) {
        await updateList();
        await refresh();
        if (offline && !isDisposed()) {
          offline = false;
          toast.clear();
          registry.reconnect();
        } else if (!isDisposed()) {
          registry.retry();
        }
        void ensureSession();
      }
    } catch (error) {
      const text = message(error);
      if (text !== undefined) {
        offline = true;
        toast.show(text);
      }
    } finally {
      polling = false;
      if (!isDisposed()) {
        timer = setTimeout(() => {
          void poll();
        }, POLL);
      }
    }
  }

  stage.clear(loading);
  updateSidebar();
  void poll();
  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      generation += 1;
      clearTimeout(timer);
      toast.clear();
      registry.dispose();
      sidebar.dispose();
      main.remove();
    },
  };
}
