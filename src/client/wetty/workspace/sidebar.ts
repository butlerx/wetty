import { button, children, element, icon, iconButton, describe } from '../dom';
import { closeSettings, createCollapse } from '../sidebar';
import type { Name } from './names';

export interface SidebarTab extends Name {
  id: string;
  panes: number;
}

export interface SidebarSession extends Name {
  id: string;
  activeTab?: string;
  tabs: SidebarTab[];
}

export interface SidebarModel {
  sessions: SidebarSession[];
  selected?: string;
  /** Whether a session is being created. */
  creating: boolean;
}

export interface SidebarHandlers {
  selectSession(id: string): void;
  newSession(): void;
  /** An empty label makes the name automatic again, here and for a tab. */
  renameSession(id: string, label: string): void;
  deleteSession(id: string): void;
  newTab(): void;
  selectTab(sessionId: string, id: string): void;
  renameTab(sessionId: string, id: string, label: string): void;
  closeTab(sessionId: string, id: string): void;
  /** Puts a tab just before another, or last. */
  moveTab(sessionId: string, id: string, before?: string): void;
}

export interface Sidebar {
  update(model: SidebarModel): void;
  /** Takes the tree out of the page's sidebar again. */
  dispose(): void;
}

const DRAG_START = 5;

/** One line of the tree: a button with a name, and what can be done to it. */
interface Row {
  element: HTMLElement;
  label: HTMLButtonElement;
  name: HTMLElement;
  hint: HTMLElement;
  /** Whether somebody chose the name. */
  given: boolean;
}

interface SessionNode extends Row {
  item: HTMLElement;
  toggle: HTMLButtonElement;
  list: HTMLElement;
}

interface TabNode extends Row {
  item: HTMLElement;
}

/** Swaps a row's name for a text field until Enter, Escape or a click elsewhere. */
function edit(row: Row, what: string, save: (label: string) => void): void {
  // Collapsed to its icons, the sidebar has no room for the field.
  if (row.element.classList.contains('editing') || row.element.closest('.collapsed') !== null) return;
  const shown = row.name.textContent;
  const before = row.given ? shown : '';
  const input = element('input', 'tree-input');
  input.value = before;
  input.placeholder = row.given ? 'Automatic name' : shown;
  input.maxLength = 128;
  input.setAttribute('aria-label', what);
  row.element.classList.add('editing');
  row.label.after(input);
  let open = true;
  const finish = (keep: boolean, refocus: boolean): void => {
    if (!open) return;
    open = false;
    const label = input.value.trim();
    row.element.classList.remove('editing');
    input.remove();
    if (refocus) row.label.focus();
    if (keep && label !== before) save(label);
  };
  input.addEventListener('keydown', (event) => {
    event.stopPropagation();
    if (event.key === 'Enter' && !event.isComposing) finish(true, true);
    if (event.key === 'Escape') finish(false, true);
  });
  input.addEventListener('blur', () => {
    finish(true, false);
  });
  input.focus();
  input.select();
}

function createRow(className: string, open: () => void, rename: (row: Row) => void): Row {
  const row = element('div', `tree-row ${className}`);
  const label = button('tree-label', '', open);
  const name = element('span', 'tree-name');
  const hint = element('span', 'tree-hint');
  label.append(name, hint);
  const created = { element: row, label, name, hint, given: false };
  label.addEventListener('dblclick', () => {
    rename(created);
  });
  label.addEventListener('keydown', (event) => {
    if (event.key !== 'F2') return;
    event.preventDefault();
    rename(created);
  });
  row.append(label);
  return created;
}

function setName(row: Row, { label, hint = '', given = false }: Name): void {
  row.given = given;
  row.name.textContent = label;
  row.hint.textContent = hint;
}

/** Puts the tree of sessions and their tabs in the page's sidebar, above WeTTY's own controls. */
export function createSidebar(handlers: SidebarHandlers, account: string, root: HTMLElement): Sidebar {
  const closed = new Set<string>();
  const sessions = new Map<string, SessionNode>();
  const tabs = new Map<string, TabNode>();
  let model: SidebarModel = { sessions: [], creating: false };

  const collapse = createCollapse(root, () => {
    update(model);
  });
  const newTab = iconButton('plus', 'New tab', () => {
    closeSettings();
    if (model.selected !== undefined) closed.delete(model.selected);
    handlers.newTab();
  });
  const newSession = iconButton('newSession', 'New session', () => {
    closeSettings();
    handlers.newSession();
  });
  const top = element('div', 'sidebar-bar');
  top.append(collapse.toggle, element('span', 'sidebar-gap'), newTab, newSession);
  const owner = element('div', 'sidebar-account');
  owner.append(icon('user'), element('span', 'tree-name', account));
  const tree = element('ul', 'tree');
  tree.setAttribute('aria-label', 'Sessions and tabs');
  root.prepend(top, owner, tree);

  // Up and down go through every session and tab on show.
  tree.addEventListener('keydown', (event) => {
    if (event.altKey || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
    const labels = Array.from(tree.querySelectorAll<HTMLElement>('.tree-label')).filter(
      (label) => label.closest('[hidden]') === null,
    );
    const index = labels.indexOf(document.activeElement as HTMLElement);
    if (index < 0) return;
    event.preventDefault();
    labels[index + (event.key === 'ArrowDown' ? 1 : -1)]?.focus();
  });

  const tabsOf = (sessionId: string): SidebarTab[] =>
    model.sessions.find((session) => session.id === sessionId)?.tabs ?? [];

  /** Drags a tab to another place in its session. */
  function reorder(sessionId: string, id: string, row: Row): void {
    row.label.addEventListener('keydown', (event) => {
      if (!event.altKey || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return;
      event.preventDefault();
      const all = tabsOf(sessionId);
      const index = all.findIndex((tab) => tab.id === id);
      const down = event.key === 'ArrowDown';
      if (index < 0 || (down ? index === all.length - 1 : index === 0)) return;
      handlers.moveTab(sessionId, id, all[down ? index + 2 : index - 1]?.id);
    });
    row.label.addEventListener('pointerdown', (event) => {
      // A finger scrolls the tree.
      if (event.button !== 0 || event.pointerType === 'touch') return;
      const from = event.clientY;
      let dragging = false;
      let target: { before?: string } | undefined;
      const unmark = (): void => {
        for (const node of tree.querySelectorAll('.drop-before, .drop-after')) {
          node.classList.remove('drop-before', 'drop-after');
        }
      };
      const move = (next: PointerEvent): void => {
        if (!dragging && Math.abs(next.clientY - from) < DRAG_START) return;
        dragging = true;
        row.element.classList.add('dragging');
        unmark();
        const all = tabsOf(sessionId);
        const index = all.findIndex((tab) => {
          const box = tabs.get(tab.id)?.element.getBoundingClientRect();
          return box !== undefined && next.clientY < box.top + box.height / 2;
        });
        target = { before: index < 0 ? undefined : all[index].id };
        if (index < 0) tabs.get(all[all.length - 1].id)?.element.classList.add('drop-after');
        else tabs.get(all[index].id)?.element.classList.add('drop-before');
      };
      const stop = (end: Event): void => {
        window.removeEventListener('pointermove', move);
        window.removeEventListener('pointerup', stop);
        window.removeEventListener('pointercancel', stop);
        unmark();
        row.element.classList.remove('dragging');
        if (!dragging) return;
        // The click that ends a drag doesn't open the tab.
        const swallow = (click: Event): void => {
          click.stopPropagation();
        };
        window.addEventListener('click', swallow, { capture: true, once: true });
        setTimeout(() => {
          window.removeEventListener('click', swallow, true);
        }, 0);
        const all = tabsOf(sessionId);
        const index = all.findIndex((tab) => tab.id === id);
        if (end.type === 'pointercancel' || target === undefined || index < 0) return;
        if (target.before !== id && target.before !== all[index + 1]?.id) {
          handlers.moveTab(sessionId, id, target.before);
        }
      };
      window.addEventListener('pointermove', move);
      window.addEventListener('pointerup', stop);
      window.addEventListener('pointercancel', stop);
    });
  }

  function createTab(sessionId: string, id: string): TabNode {
    const item = element('li', 'tree-item');
    const rename = (row: Row): void => {
      edit(row, 'Tab name', (label) => {
        handlers.renameTab(sessionId, id, label);
      });
    };
    const row = createRow(
      'tree-tab',
      () => {
        handlers.selectTab(sessionId, id);
        collapse.chosen();
      },
      rename,
    );
    const tile = element('span', 'tree-tile');
    tile.append(icon('prompt'));
    row.label.prepend(tile);
    row.label.dataset.windowId = id;
    const actions = element('span', 'tree-actions');
    actions.append(
      iconButton('rename', 'Rename tab', () => {
        rename(row);
      }),
      iconButton('close', 'Close tab', () => {
        handlers.closeTab(sessionId, id);
      }),
    );
    row.element.append(actions);
    item.append(row.element);
    reorder(sessionId, id, row);
    return Object.assign(row, { item });
  }

  function createSession(id: string): SessionNode {
    const item = element('li', 'tree-session');
    const rename = (row: Row): void => {
      edit(row, 'Session name', (label) => {
        handlers.renameSession(id, label);
      });
    };
    const row = createRow(
      'tree-heading',
      () => {
        closed.delete(id);
        handlers.selectSession(id);
        update(model);
      },
      rename,
    );
    const fold = iconButton('chevron', 'Collapse session', () => {
      if (!closed.delete(id)) closed.add(id);
      update(model);
    });
    fold.classList.add('tree-fold');
    const actions = element('span', 'tree-actions');
    actions.append(
      iconButton('rename', 'Rename session', () => {
        rename(row);
      }),
      iconButton('remove', 'Delete session', () => {
        handlers.deleteSession(id);
      }),
    );
    row.element.prepend(fold);
    row.element.append(actions);
    const list = element('ul', 'tree-tabs');
    item.append(row.element, list);
    return Object.assign(row, { item, toggle: fold, list });
  }

  function update(next: SidebarModel): void {
    model = next;
    newSession.disabled = next.creating;
    newTab.disabled = next.selected === undefined;
    const keptTabs = new Set<string>();
    const items = next.sessions.map((session) => {
      const node = sessions.get(session.id) ?? createSession(session.id);
      sessions.set(session.id, node);
      const isSelected = session.id === next.selected;
      const isOpen = !closed.has(session.id);
      setName(node, session);
      node.item.classList.toggle('selected', isSelected);
      node.toggle.setAttribute('aria-expanded', String(isOpen));
      describe(node.toggle, isOpen ? 'Collapse session' : 'Expand session');
      node.list.hidden = !isOpen;
      children(
        node.list,
        session.tabs.map((tab) => {
          keptTabs.add(tab.id);
          const row = tabs.get(tab.id) ?? createTab(session.id, tab.id);
          tabs.set(tab.id, row);
          setName(row, tab);
          // Only its icon shows while the sidebar is collapsed.
          const name = [`${session.label}:`, tab.label, tab.hint].filter(Boolean).join(' ');
          row.label.setAttribute('aria-label', name);
          if (root.classList.contains('collapsed')) row.label.dataset.tip = name;
          else delete row.label.dataset.tip;
          row.element.classList.toggle('stacked', tab.panes > 1);
          const isCurrent = isSelected && tab.id === session.activeTab;
          row.element.classList.toggle('current', isCurrent);
          if (isCurrent) row.label.setAttribute('aria-current', 'page');
          else row.label.removeAttribute('aria-current');
          return row.item;
        }),
      );
      return node.item;
    });
    children(tree, items);
    for (const id of tabs.keys()) if (!keptTabs.has(id)) tabs.delete(id);
    const kept = new Set(next.sessions.map((session) => session.id));
    for (const id of sessions.keys()) if (!kept.has(id)) sessions.delete(id);
  }

  return {
    update,
    dispose(): void {
      collapse.dispose();
      for (const node of [top, owner, tree]) node.remove();
    },
  };
}
