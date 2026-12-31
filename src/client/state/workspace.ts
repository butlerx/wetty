/** Which sessions there are, which is open, and every change to them. Knows nothing of the page. */
import { AuthenticationRequired } from '../wetty/auth';
import { blocksOf, nameOfPane, nameOfTab, treeSession, type Tree } from './tree';
import type { WorkspaceApi } from '../api/workspace';
import type { Action, PaneSummary, RexBlock, RexWindow, SessionSummary, SessionView } from '../wetty/workspace/types';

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

/** Where a workspace is shown. */
export interface WorkspaceScreen {
  updateTree(tree: Tree): void;
  /** Shows a session's panes. The same view again puts back what the visitor moved. */
  show(view: SessionView): void;
  /** Lets go of every pane: another session is on its way, or there is none. */
  clear(reason: 'loading' | 'empty'): void;
  /** Tells the visitor something, for `lasts` milliseconds or until the next message. */
  notify(text: string, options?: { undo?: () => void; lasts?: number }): void;
  /** The server answers again after a failure. */
  reconnected(): void;
  /** Gives a pane the keyboard. */
  focus(blockId: string): void;
}

export interface Workspace {
  start(): void;
  dispose(): void;
  paneTitle(block: RexBlock): string;
  tabTitle(win: RexWindow, index: number): string;
  /** While held, such as during a drag, nothing the server sends is shown. */
  hold(held: boolean): void;
  /** Changes a session, or the open one. */
  act(action: Action, sessionId?: string): void;
  selectSession(id: string): void;
  selectTab(sessionId: string, id: string): void;
  newSession(): void;
  deleteSession(id: string): void;
}

export function createWorkspace(api: WorkspaceApi, screen: WorkspaceScreen): Workspace {
  /** What runs in each pane, as of the last list of sessions. */
  let summaries = new Map<string, PaneSummary>();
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

  const tree = (): Tree => ({
    sessions: sessions.map((session) => treeSession(session, view, summaries)),
    selected,
    creating,
  });

  function updateTree(): void {
    screen.updateTree(tree());
  }

  function message(error: unknown): string | undefined {
    if (isDisposed() || error instanceof AuthenticationRequired) return undefined;
    return error instanceof Error ? error.message : 'Workspace unavailable. Check your connection and retry.';
  }

  /** Lets go of the open session until another view arrives. */
  function leave(id: string | undefined): void {
    generation += 1;
    selected = id;
    view = undefined;
    screen.clear('loading');
    updateTree();
  }

  function choose(id: string): void {
    if (id === selected) return;
    leave(id);
    void refresh().catch(reportAction);
  }

  function render(next: SessionView): void {
    view = next;
    screen.show(next);
    updateTree();
  }

  /** Shows a view the server sent, unless it is older than the one on show. */
  function reconcile(next: SessionView): void {
    if (next.session_id !== selected || !Number.isFinite(next.revision)) throw new Error('Invalid session view');
    if (view !== undefined && next.revision <= view.revision) return;
    render(next);
  }

  function open(next: SessionView): void {
    if (next.session_id !== selected) leave(next.session_id);
    // Even at the same revision, so what a failed request left behind goes.
    else generation += 1;
    if (!sessions.some((session) => session.session_id === next.session_id)) {
      sessions = [...sessions, { session_id: next.session_id, label: next.label }];
    }
    reconcile(next);
  }

  function focusTerminal(): void {
    const win = view?.windows?.find((item) => item.window_id === view?.active_window_id);
    if (win?.focused_block_id !== undefined) screen.focus(win.focused_block_id);
  }

  function reportAction(error: unknown): void {
    const text = message(error);
    if (text !== undefined) screen.notify(text, { lasts: ERROR_LASTS });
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
    const session = tree().sessions.find((item) => item.id === sessionId);
    return `“${session?.tabs.find((tab) => tab.id === action.window_id)?.label ?? 'the tab'}”`;
  }

  function offerUndo(what: string): void {
    screen.notify(what, { undo, lasts: UNDO_LASTS });
  }

  function perform(id: string, action: Action): void {
    void mutate(async () => {
      if (!stillOpen(id, action)) return;
      const closed = closedName(id, action);
      const opens = action.type === 'focus_window' || action.type === 'new_window';
      const next = await api.act(id, action);
      if (isDisposed()) return;
      if (opens || id === selected) open(next);
      if (closed !== undefined) offerUndo(`Closed ${closed}`);
      if (id !== selected || RENAMES.has(action.type)) await updateList();
      if (id === selected && TAKES_KEYBOARD.has(action.type)) focusTerminal();
    });
  }

  function undo(): void {
    void mutate(async () => {
      const next = await api.undo();
      if (isDisposed()) return;
      open(next);
      await updateList();
      focusTerminal();
    });
  }

  async function newSession(): Promise<void> {
    if (creating) return;
    creating = true;
    updateTree();
    await mutate(async () => {
      createFailed = true;
      const next = await api.create();
      createFailed = false;
      if (isDisposed()) return;
      open(next);
      await updateList();
      focusTerminal();
    });
    creating = false;
    if (isDisposed()) return;
    if (createFailed && sessions.length === 0) screen.clear('empty');
    updateTree();
  }

  async function deleteSession(id: string): Promise<void> {
    await mutate(async () => {
      const session = sessions.find((item) => item.session_id === id);
      if (session === undefined) return;
      const name = treeSession(session, view, summaries).label;
      await api.remove(id);
      if (isDisposed()) return;
      sessions = sessions.filter((item) => item !== session);
      if (id === selected) leave(undefined);
      generation += 1;
      updateTree();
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
    const list = await api.list();
    if (isDisposed() || stamp !== generation) return;
    listed = true;
    sessions = list.sessions;
    const panes = sessions.flatMap((session) => session.tabs ?? []).flatMap((tab) => tab.panes ?? []);
    const renamed = panes.some((pane) => JSON.stringify(pane) !== JSON.stringify(summaries.get(pane.block_id)));
    summaries = new Map(panes.map((pane) => [pane.block_id, pane]));
    if (renamed && view !== undefined && !held) screen.show(view);
    const known = (id?: string | null): boolean => sessions.some((session) => session.session_id === id);
    if (selected !== undefined && !known(selected)) leave(undefined);
    if (selected === undefined && sessions.length > 0) {
      choose(known(list.active_session_id) ? (list.active_session_id ?? '') : sessions[0].session_id);
    } else {
      updateTree();
    }
  }

  async function refresh(): Promise<void> {
    const id = selected;
    const stamp = generation;
    if (id === undefined) return;
    const next = await api.view(id);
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
          screen.reconnected();
        }
        void ensureSession();
      }
    } catch (error) {
      const text = message(error);
      if (text !== undefined) {
        offline = true;
        screen.notify(text);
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

  return {
    start(): void {
      screen.clear('loading');
      updateTree();
      void poll();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      generation += 1;
      clearTimeout(timer);
    },
    paneTitle: (block) => nameOfPane(block, summaries).label,
    tabTitle: (win, index) => nameOfTab(win, index, summaries).label,
    hold(value): void {
      held = value;
    },
    act(action, sessionId = selected): void {
      if (sessionId !== undefined) perform(sessionId, action);
    },
    selectSession: choose,
    selectTab(sessionId, id): void {
      if (sessionId === selected && id === view?.active_window_id) focusTerminal();
      else perform(sessionId, { type: 'focus_window', window_id: id });
    },
    newSession(): void {
      void newSession();
    },
    deleteSession(id): void {
      void deleteSession(id);
    },
  };
}
