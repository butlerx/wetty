export interface WorkspacePane {
  element: HTMLElement;
  activate(active: boolean): void;
  fit(): void;
  /** Takes the keyboard, once the terminal is there. */
  focus?(): void;
  /** Reattach a disconnected block without changing the authoritative layout. */
  reconnect?(): void;
  /** Called while the server answers: reattach if the connection dropped by itself. */
  retry?(): void;
  dispose(): void;
}

export type PaneFactory = (container: HTMLElement, sessionId: string, blockId: string) => WorkspacePane;

export interface PaneRegistry {
  get(id: string, sessionId: string, container: HTMLElement): WorkspacePane;
  find(id: string): WorkspacePane | undefined;
  reconnect(): void;
  retry(): void;
  retain(ids: Set<string>): void;
  activate(id?: string): void;
  dispose(): void;
}

/** Stable keyed pane ownership, independent of view/layout wrapper lifetimes. */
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
      for (const pane of panes.values()) pane.reconnect?.();
    },
    retry(): void {
      for (const pane of panes.values()) pane.retry?.();
    },
    retain(ids): void {
      for (const [id, pane] of panes) {
        if (!ids.has(id)) {
          pane.dispose();
          panes.delete(id);
        }
      }
    },
    activate(id): void {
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
