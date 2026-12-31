import { render } from 'preact';

import { createWorkspaceApi } from '../api/workspace';
import { createWorkspace } from '../state/workspace';
import { createPaneRegistry, type PaneFactory } from '../wetty/workspace/registry';
import { mountSidebar } from './Sidebar';
import { Stage } from './Stage';
import { Toast } from './Toast';
import type { VisitAuth } from '../wetty/auth';

export interface WorkspaceOptions {
  /** Whose sessions these are. */
  account?: string;
  /** The page's sidebar, which gets the tree of sessions and tabs. */
  sidebar: HTMLElement;
}

/** Puts a Rex workspace on the page: its panes in `root`, and its tree in the sidebar. */
export function mountWorkspace(
  root: HTMLElement,
  auth: VisitAuth,
  createPane: PaneFactory,
  { account = 'Sessions', sidebar }: WorkspaceOptions,
): { dispose(): void } {
  const registry = createPaneRegistry(createPane);
  const workspace = createWorkspace(createWorkspaceApi(auth), registry.reconnect);
  const unmountSidebar = mountSidebar(sidebar, workspace, account);
  render(
    <div class="workspace">
      <Stage workspace={workspace} registry={registry} />
      <Toast workspace={workspace} />
    </div>,
    root,
  );
  workspace.start();

  let disposed = false;
  return {
    dispose(): void {
      if (disposed) return;
      disposed = true;
      workspace.dispose();
      unmountSidebar();
      render(null, root);
    },
  };
}
