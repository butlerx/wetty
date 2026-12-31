/** Puts a Rex workspace on the page: its state in the sidebar, the stage and the toast. */
import { createWorkspaceApi } from '../api/workspace';
import { createWorkspace, type Workspace } from '../state/workspace';
import { button, element, notice } from './dom';
import { createPaneRegistry, type PaneFactory } from './workspace/registry';
import { createSidebar } from './workspace/sidebar';
import { createStage } from './workspace/stage';
import { createToast } from './workspace/toast';
import type { VisitAuth } from './auth';

export { createPaneRegistry, type PaneFactory, type WorkspacePane } from './workspace/registry';
export type { SessionView } from './workspace/types';

export interface WorkspaceOptions {
  /** Whose sessions these are. */
  account?: string;
  /** The page's sidebar, which gets the tree of sessions and tabs. */
  sidebar: HTMLElement;
}

export function mountWorkspace(
  root: HTMLElement,
  auth: VisitAuth,
  createPane: PaneFactory,
  { account = 'Sessions', sidebar: aside }: WorkspaceOptions,
): { dispose(): void } {
  // The stage and sidebar ask things of it, and it draws on them.
  let workspace: Workspace;
  const registry = createPaneRegistry(createPane);
  const toast = createToast();
  const loading = element('p', 'workspace-loading', 'Loading…');
  const newSession = (): void => {
    workspace.newSession();
  };
  const createButton = button('', 'New session', newSession);
  const noSession = notice('div', createButton);
  noSession.show('No session', 'Start a session to open a terminal.');
  const newTab = (): void => {
    workspace.act({ type: 'new_window' });
  };
  const noTabs = notice('div', button('', 'New tab', newTab));
  noTabs.show('No tabs', 'Every tab in this session is closed. Open one to start a shell.');

  const stage = createStage({
    registry,
    act: (action) => {
      workspace.act(action);
    },
    hold: (held) => {
      workspace.hold(held);
    },
    paneTitle: (block) => workspace.paneTitle(block),
    tabTitle: (win, index) => workspace.tabTitle(win, index),
    noTabs: noTabs.element,
  });
  const sidebar = createSidebar(
    {
      selectSession: (id) => {
        workspace.selectSession(id);
      },
      newSession,
      renameSession: (id, label) => {
        workspace.act({ type: 'set_label', label }, id);
      },
      deleteSession: (id) => {
        workspace.deleteSession(id);
      },
      newTab,
      selectTab: (sessionId, id) => {
        workspace.selectTab(sessionId, id);
      },
      renameTab: (sessionId, id, label) => {
        workspace.act({ type: 'set_window_label', window_id: id, label }, sessionId);
      },
      closeTab: (sessionId, id) => {
        workspace.act({ type: 'close_window', window_id: id }, sessionId);
      },
      moveTab: (sessionId, id, before) => {
        workspace.act({ type: 'move_window', window_id: id, before_window_id: before }, sessionId);
      },
    },
    account,
    aside,
  );
  workspace = createWorkspace(createWorkspaceApi(auth), {
    updateTree(tree): void {
      sidebar.update(tree);
      createButton.disabled = tree.creating;
    },
    show(view): void {
      stage.render(view);
    },
    clear(reason): void {
      stage.clear(reason === 'loading' ? loading : noSession.element);
    },
    notify(text, { undo, lasts } = {}): void {
      toast.show(text, { action: undo && { label: 'Undo', run: undo }, lasts });
    },
    reconnected(): void {
      toast.clear();
      registry.reconnect();
    },
    focus(blockId): void {
      registry.find(blockId)?.focus?.();
    },
  });
  const main = element('div', 'workspace');
  main.append(stage.element, toast.element);
  root.replaceChildren(main);
  workspace.start();

  let disposed = false;
  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      workspace.dispose();
      toast.clear();
      registry.dispose();
      sidebar.dispose();
      main.remove();
    },
  };
}
