import { render, type JSX, type TargetedKeyboardEvent } from 'preact';
import { useRef, useState } from 'preact/hooks';

import { closeSettings } from '../wetty/sidebar';
import { Icon, IconButton } from './IconButton';
import { TreeRow } from './TreeRow';
import { useCollapse } from './useCollapse';
import { useReorder, type Drag } from './useReorder';
import type { TreeSession, TreeTab } from '../state/tree';
import type { Workspace } from '../state/workspace';

interface TabProps {
  workspace: Workspace;
  session: TreeSession;
  tab: TreeTab;
  current: boolean;
  collapsed: boolean;
  chosen: () => void;
  drag?: Drag;
  press: (event: PointerEvent, id: string) => void;
  nudge: (id: string, down: boolean) => void;
}

function Tab({ workspace, session, tab, current, collapsed, chosen, drag, press, nudge }: TabProps): JSX.Element {
  const name = [`${session.label}:`, tab.label, tab.hint].filter(Boolean).join(' ');
  const target = drag?.target?.id === tab.id ? drag.target.side : undefined;
  return (
    <li class="tree-item">
      <TreeRow
        what="tab"
        name={tab}
        collapsed={collapsed}
        class={{
          'tree-tab': true,
          stacked: tab.panes > 1,
          current,
          dragging: drag?.id === tab.id,
          'drop-before': target === 'before',
          'drop-after': target === 'after',
        }}
        label={{
          'aria-label': name,
          'aria-current': current ? 'page' : undefined,
          'data-window-id': tab.id,
          // Only its icon shows while the sidebar is collapsed.
          'data-tip': collapsed ? name : undefined,
          onPointerDown: (event) => {
            press(event, tab.id);
          },
          onKeyDown: (event) => {
            if (!event.altKey || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
            event.preventDefault();
            nudge(tab.id, event.key === 'ArrowDown');
          },
        }}
        tile={
          <span class="tree-tile">
            <Icon name="prompt" />
          </span>
        }
        open={() => {
          workspace.selectTab(session.id, tab.id);
          chosen();
        }}
        rename={(label) => {
          workspace.act({ type: 'set_window_label', window_id: tab.id, label }, session.id);
        }}
      >
        <IconButton
          icon="close"
          label="Close tab"
          onClick={() => {
            workspace.act({ type: 'close_window', window_id: tab.id }, session.id);
          }}
        />
      </TreeRow>
    </li>
  );
}

interface SessionProps {
  workspace: Workspace;
  session: TreeSession;
  selected: boolean;
  folded: boolean;
  fold: (folded: boolean) => void;
  collapsed: boolean;
  chosen: () => void;
}

function Session({ workspace, session, selected, folded, fold, collapsed, chosen }: SessionProps): JSX.Element {
  const list = useRef<HTMLUListElement>(null);
  const reorder = useReorder(workspace, session.id, list);
  return (
    <li class={selected ? 'tree-session selected' : 'tree-session'}>
      <TreeRow
        what="session"
        name={session}
        collapsed={collapsed}
        class={{ 'tree-heading': true }}
        lead={
          <IconButton
            icon="chevron"
            class="tree-fold"
            label={folded ? 'Expand session' : 'Collapse session'}
            expanded={!folded}
            onClick={() => {
              fold(!folded);
            }}
          />
        }
        open={() => {
          fold(false);
          workspace.selectSession(session.id);
        }}
        rename={(label) => {
          workspace.act({ type: 'set_label', label }, session.id);
        }}
      >
        <IconButton
          icon="remove"
          label="Delete session"
          onClick={() => {
            workspace.deleteSession(session.id);
          }}
        />
      </TreeRow>
      <ul ref={list} class="tree-tabs" hidden={folded}>
        {session.tabs.map((tab) => (
          <Tab
            key={tab.id}
            workspace={workspace}
            session={session}
            tab={tab}
            current={selected && tab.id === session.activeTab}
            collapsed={collapsed}
            chosen={chosen}
            {...reorder}
          />
        ))}
      </ul>
    </li>
  );
}

/** Up and down go through every session and tab on show. */
function walk(event: TargetedKeyboardEvent<HTMLUListElement>): void {
  if (event.altKey || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
  const labels = Array.from(event.currentTarget.querySelectorAll<HTMLElement>('.tree-label')).filter(
    (label) => label.closest('[hidden]') === null,
  );
  const index = labels.indexOf(document.activeElement as HTMLElement);
  if (index < 0) return;
  event.preventDefault();
  labels[index + (event.key === 'ArrowDown' ? 1 : -1)]?.focus();
}

interface SidebarProps {
  aside: HTMLElement;
  workspace: Workspace;
  account: string;
}

function Sidebar({ aside, workspace, account }: SidebarProps): JSX.Element {
  const { sessions, selected, creating } = workspace.tree.value;
  const { collapsed, open, toggle, chosen } = useCollapse(aside);
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set());

  function fold(id: string, value: boolean): void {
    setFolded((before) => {
      const next = new Set(before);
      if (value) next.add(id);
      else next.delete(id);
      return next;
    });
  }

  return (
    <>
      <div class="sidebar-bar">
        <IconButton icon="sidebar" label={open ? 'Hide sidebar' : 'Show sidebar'} expanded={open} onClick={toggle} />
        <span class="sidebar-gap" />
        <IconButton
          icon="plus"
          label="New tab"
          disabled={selected === undefined}
          onClick={() => {
            closeSettings();
            if (selected !== undefined) fold(selected, false);
            workspace.act({ type: 'new_window' });
          }}
        />
        <IconButton
          icon="newSession"
          label="New session"
          disabled={creating}
          onClick={() => {
            closeSettings();
            workspace.newSession();
          }}
        />
      </div>
      <div class="sidebar-account">
        <Icon name="user" />
        <span class="tree-name">{account}</span>
      </div>
      <ul class="tree" aria-label="Sessions and tabs" onKeyDown={walk}>
        {sessions.map((session) => (
          <Session
            key={session.id}
            workspace={workspace}
            session={session}
            selected={session.id === selected}
            folded={folded.has(session.id)}
            fold={(value) => {
              fold(session.id, value);
            }}
            collapsed={collapsed}
            chosen={chosen}
          />
        ))}
      </ul>
    </>
  );
}

/** Puts the tree of sessions and their tabs in the page's sidebar, above WeTTY's own controls. */
export function mountSidebar(aside: HTMLElement, workspace: Workspace, account: string): () => void {
  const mount = document.createElement('div');
  mount.className = 'sidebar-mount';
  aside.prepend(mount);
  render(<Sidebar aside={aside} workspace={workspace} account={account} />, mount);
  return () => {
    render(null, mount);
    mount.remove();
  };
}
