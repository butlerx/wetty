/** Which sessions there are, which is open, and every change to them. Knows nothing of the page. */
import { computed, signal, type ReadonlySignal } from '@preact/signals';

import { AuthenticationRequired } from '../wetty/auth';
import { blocksOf, nameOfPane, nameOfTab, treeSession, type Summaries, type Tree } from './tree';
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

/** Something to tell the visitor. */
export interface Message {
  text: string;
  /** Undoes what it tells of. */
  undo?: () => void;
}

export interface Workspace {
  /** Every session and its tabs, for the sidebar. */
  readonly tree: ReadonlySignal<Tree>;
  /** The open session's panes, once they have come. */
  readonly view: ReadonlySignal<SessionView | undefined>;
  /** Whether the last session asked for could not be created. */
  readonly createFailed: ReadonlySignal<boolean>;
  readonly message: ReadonlySignal<Message | undefined>;
  /** The pane that is to have the keyboard. Each request is another object. */
  readonly focusRequest: ReadonlySignal<{ blockId: string } | undefined>;
  start(): void;
  dispose(): void;
  paneTitle(block: RexBlock): string;
  tabTitle(win: RexWindow, index: number): string;
  /** Asks the server for what there is now, after anything still under way. Resolves to whether it could ask. */
  check: () => Promise<boolean>;
  /** While held, such as during a drag, nothing the server sends is shown. */
  hold: (held: boolean) => void;
  /** Changes a session, or the open one. */
  act: (action: Action, sessionId?: string) => void;
  selectSession(id: string): void;
  selectTab(sessionId: string, id: string): void;
  newSession: () => void;
  deleteSession(id: string): void;
}

/** What the workspace tells its panes' connections. */
export interface Connections {
  /** The server answers again after a failure. */
  reconnect(): void;
  /** The server answers, as it did before. */
  retry(): void;
}

export function createWorkspace(api: WorkspaceApi, connections: Connections): Workspace {
  /** What runs in each pane, as of the last list of sessions. */
  const summaries = signal<Summaries>(new Map<string, PaneSummary>());
  let disposed = false;
  const isDisposed = (): boolean => disposed;
  const sessions = signal<SessionSummary[]>([]);
  let listed = false;
  const selected = signal<string | undefined>(undefined);
  const view = signal<SessionView | undefined>(undefined);
  let generation = 0;
  let polling: Promise<boolean> | undefined;
  let offline = false;
  let pending = 0;
  let queue: Promise<void> = Promise.resolve();
  let held = false;
  const creating = signal(false);
  // One failure stops the automatic session; the visitor can still ask for it.
  const createFailed = signal(false);
  const message = signal<Message | undefined>(undefined);
  let expiry: ReturnType<typeof setTimeout> | undefined;
  const focusRequest = signal<{ blockId: string } | undefined>(undefined);
  let timer: ReturnType<typeof setTimeout> | undefined;

  const tree = computed<Tree>(() => ({
    sessions: sessions.value.map((session) => treeSession(session, view.value, summaries.value)),
    selected: selected.value,
    creating: creating.value,
  }));

  function clearMessage(): void {
    clearTimeout(expiry);
    message.value = undefined;
  }

  /** Tells the visitor something, for `lasts` milliseconds or until the next message. */
  function notify(text: string, { undo: revert, lasts }: { undo?: () => void; lasts?: number } = {}): void {
    clearMessage();
    message.value = {
      text,
      undo:
        revert &&
        (() => {
          clearMessage();
          revert();
        }),
    };
    if (lasts !== undefined) expiry = setTimeout(clearMessage, lasts);
  }

  function describe(error: unknown): string | undefined {
    if (isDisposed() || error instanceof AuthenticationRequired) return undefined;
    return error instanceof Error ? error.message : 'Workspace unavailable. Check your connection and retry.';
  }

  /** Lets go of the open session until another view arrives. */
  function leave(id: string | undefined): void {
    generation += 1;
    selected.value = id;
    view.value = undefined;
    focusRequest.value = undefined;
  }

  function choose(id: string): void {
    if (id === selected.value) return;
    leave(id);
    void refresh().catch(reportAction);
  }

  /** Shows a view the server sent, unless it is older than the one on show. */
  function reconcile(next: SessionView): void {
    if (next.session_id !== selected.value || !Number.isFinite(next.revision)) {
      throw new Error('Invalid session view');
    }
    if (view.value !== undefined && next.revision <= view.value.revision) return;
    view.value = next;
  }

  function open(next: SessionView): void {
    if (next.session_id !== selected.value) leave(next.session_id);
    // Even at the same revision, so what a failed request left behind goes.
    else generation += 1;
    if (!sessions.value.some((session) => session.session_id === next.session_id)) {
      sessions.value = [...sessions.value, { session_id: next.session_id, label: next.label }];
    }
    reconcile(next);
  }

  function focusTerminal(): void {
    const win = view.value?.windows?.find((item) => item.window_id === view.value?.active_window_id);
    if (win?.focused_block_id !== undefined) focusRequest.value = { blockId: win.focused_block_id };
  }

  function reportAction(error: unknown): void {
    const text = describe(error);
    if (text !== undefined) notify(text, { lasts: ERROR_LASTS });
  }

  /** Runs one change after another, in the order they were asked for. */
  async function mutate(change: () => Promise<void>): Promise<void> {
    pending += 1;
    const run = queue.then(async () => {
      try {
        if (!isDisposed()) await change();
      } catch (error) {
        reportAction(error);
        // Another view, though the same: it puts back a split that was dragged.
        if (!isDisposed() && view.value !== undefined) view.value = { ...view.value };
      } finally {
        pending -= 1;
      }
    });
    queue = run;
    await run;
  }

  /** Whether what an action closes is still there: a second click on a close button may find it gone. */
  function stillOpen(sessionId: string, action: Action): boolean {
    if (view.value?.session_id !== sessionId) return true;
    if (action.type === 'close_window') {
      return view.value.windows?.some((win) => win.window_id === action.window_id) ?? false;
    }
    if (action.type === 'close_block') {
      return (view.value.windows ?? []).flatMap(blocksOf).some((block) => block.block_id === action.block_id);
    }
    return true;
  }

  function closedName(sessionId: string, action: Action): string | undefined {
    if (action.type === 'close_block') return 'the pane';
    if (action.type !== 'close_window') return undefined;
    const session = tree.value.sessions.find((item) => item.id === sessionId);
    return `“${session?.tabs.find((tab) => tab.id === action.window_id)?.label ?? 'the tab'}”`;
  }

  function offerUndo(what: string): void {
    notify(what, { undo, lasts: UNDO_LASTS });
  }

  function perform(id: string, action: Action): void {
    void mutate(async () => {
      if (!stillOpen(id, action)) return;
      const closed = closedName(id, action);
      const opens = action.type === 'focus_window' || action.type === 'new_window';
      const next = await api.act(id, action);
      if (isDisposed()) return;
      if (opens || id === selected.value) open(next);
      if (closed !== undefined) offerUndo(`Closed ${closed}`);
      if (id !== selected.value || RENAMES.has(action.type)) await updateList();
      if (id === selected.value && TAKES_KEYBOARD.has(action.type)) focusTerminal();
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
    if (creating.value) return;
    creating.value = true;
    await mutate(async () => {
      const next = await api.create().catch((error: unknown) => {
        createFailed.value = true;
        throw error;
      });
      createFailed.value = false;
      if (isDisposed()) return;
      open(next);
      await updateList();
      focusTerminal();
    });
    creating.value = false;
  }

  async function deleteSession(id: string): Promise<void> {
    await mutate(async () => {
      const session = sessions.value.find((item) => item.session_id === id);
      if (session === undefined) return;
      const name = treeSession(session, view.value, summaries.value).label;
      await api.remove(id);
      if (isDisposed()) return;
      sessions.value = sessions.value.filter((item) => item !== session);
      if (id === selected.value) leave(undefined);
      generation += 1;
      offerUndo(`Deleted “${name}”`);
      await updateList();
    });
    await ensureSession();
  }

  /** There is always a session to type in: the first visit, and deleting the last one, start one. */
  async function ensureSession(): Promise<void> {
    if (isDisposed() || sessions.value.length > 0 || createFailed.value || pending > 0 || !listed) return;
    await newSession();
  }

  async function updateList(): Promise<void> {
    const stamp = generation;
    const list = await api.list();
    if (isDisposed() || stamp !== generation) return;
    listed = true;
    sessions.value = list.sessions;
    const panes = sessions.value.flatMap((session) => session.tabs ?? []).flatMap((tab) => tab.panes ?? []);
    summaries.value = new Map(panes.map((pane) => [pane.block_id, pane]));
    const known = (id?: string | null): boolean => sessions.value.some((session) => session.session_id === id);
    if (selected.value !== undefined && !known(selected.value)) leave(undefined);
    if (selected.value === undefined && sessions.value.length > 0) {
      choose(known(list.active_session_id) ? (list.active_session_id ?? '') : sessions.value[0].session_id);
    }
  }

  async function refresh(): Promise<void> {
    const id = selected.value;
    const stamp = generation;
    if (id === undefined) return;
    const next = await api.view(id);
    if (isDisposed() || stamp !== generation || held) return;
    reconcile(next);
  }

  /** Resolves to whether it asked: a change under way or a drag comes first. */
  async function pollOnce(): Promise<boolean> {
    clearTimeout(timer);
    const free = pending === 0 && !held;
    try {
      if (free) {
        await updateList();
        await refresh();
        if (offline && !isDisposed()) {
          offline = false;
          clearMessage();
          connections.reconnect();
        } else if (!isDisposed()) {
          connections.retry();
        }
        void ensureSession();
      }
    } catch (error) {
      const text = describe(error);
      if (text !== undefined) {
        offline = true;
        notify(text);
      }
    } finally {
      if (!isDisposed()) {
        timer = setTimeout(() => {
          void poll();
        }, POLL);
      }
    }
    return free;
  }

  /** One at a time: asking during a poll waits for that one. */
  async function poll(): Promise<boolean> {
    if (isDisposed()) return false;
    polling ??= pollOnce().finally(() => {
      polling = undefined;
    });
    return polling;
  }

  return {
    tree,
    view,
    createFailed,
    message,
    focusRequest,
    start(): void {
      void poll();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      generation += 1;
      clearTimeout(timer);
      clearTimeout(expiry);
    },
    paneTitle: (block) => nameOfPane(block, summaries.value).label,
    tabTitle: (win, index) => nameOfTab(win, index, summaries.value).label,
    async check(): Promise<boolean> {
      await queue;
      // One already under way may have asked too early to know.
      await polling;
      return poll();
    },
    hold(value): void {
      held = value;
    },
    act(action, sessionId = selected.value): void {
      if (sessionId !== undefined) perform(sessionId, action);
    },
    selectSession: choose,
    selectTab(sessionId, id): void {
      if (sessionId === selected.value && id === view.value?.active_window_id) focusTerminal();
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
