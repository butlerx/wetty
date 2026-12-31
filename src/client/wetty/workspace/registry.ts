import type { ReadonlySignal } from '@preact/signals';

export interface WorkspacePane {
  /** Why it is disconnected, while it is. */
  readonly problem: ReadonlySignal<string | undefined>;
  /** The terminal's background, once it has one. */
  readonly background: ReadonlySignal<string | undefined>;
  activate(active: boolean): void;
  fit(): void;
  /** Takes the keyboard, once the terminal is there. */
  focus(): void;
  /** Connects again, if it is disconnected. */
  reconnect(): void;
  /** Called while the server answers: connects again if the connection dropped by itself. */
  retry(): void;
  dispose(): void;
}

export type PaneFactory = (container: HTMLElement, sessionId: string, blockId: string) => WorkspacePane;

export interface PaneRegistry {
  get(id: string, sessionId: string, container: HTMLElement): WorkspacePane;
  find(id: string): WorkspacePane | undefined;
  /** Connects every disconnected pane again. */
  reconnect(): void;
  /** Offers every pane a retry. */
  retry(): void;
  remove(id: string): void;
  activate(id?: string): void;
}

/** The panes there are, by block. */
export function createPaneRegistry(create: PaneFactory): PaneRegistry {
  const panes = new Map<string, WorkspacePane>();
  return {
    get(id, sessionId, container): WorkspacePane {
      let pane = panes.get(id);
      if (pane === undefined) {
        pane = create(container, sessionId, id);
        panes.set(id, pane);
      }
      return pane;
    },
    find(id): WorkspacePane | undefined {
      return panes.get(id);
    },
    reconnect(): void {
      for (const pane of panes.values()) pane.reconnect();
    },
    retry(): void {
      for (const pane of panes.values()) pane.retry();
    },
    remove(id): void {
      panes.get(id)?.dispose();
      panes.delete(id);
    },
    activate(id): void {
      // Release shared configuration before the next pane acquires it.
      for (const [key, pane] of panes) if (key !== id) pane.activate(false);
      if (id !== undefined) panes.get(id)?.activate(true);
    },
  };
}
