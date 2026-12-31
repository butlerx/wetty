/** Puts a Rex workspace on the page: its state in the sidebar, the stage and the toast. */
import { effect } from '@preact/signals';

import { createWorkspaceApi } from '../api/workspace';
import { createWorkspace, type Workspace } from '../state/workspace';
import { mountSidebar } from '../ui/Sidebar';
import { button, element, notice } from './dom';
import { createPaneRegistry, type PaneFactory } from './workspace/registry';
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
  // The stage asks things of it, and it draws on the stage.
  let workspace: Workspace;
  const registry = createPaneRegistry(createPane);
  const toast = createToast();
  const loading = element('p', 'workspace-loading', 'Loading…');
  const createButton = button('', 'New session', () => {
    workspace.newSession();
  });
  const noSession = notice('div', createButton);
  noSession.show('No session', 'Start a session to open a terminal.');
  const noTabs = notice(
    'div',
    button('', 'New tab', () => {
      workspace.act({ type: 'new_window' });
    }),
  );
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
  workspace = createWorkspace(createWorkspaceApi(auth), {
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
  const stopCreating = effect(() => {
    createButton.disabled = workspace.tree.value.creating;
  });
  const unmountSidebar = mountSidebar(aside, workspace, account);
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
      stopCreating();
      unmountSidebar();
      main.remove();
    },
  };
}
