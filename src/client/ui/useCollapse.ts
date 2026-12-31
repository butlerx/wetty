import { useLayoutEffect, useState } from 'preact/hooks';

import { closeSettings, onSettings, recall, remember, settingsOpen } from '../wetty/sidebar';

const NARROW = 700;
const COLLAPSED_KEY = 'wetty:sidebar-collapsed';

const narrow = (): boolean => window.innerWidth < NARROW;

export interface Collapse {
  collapsed: boolean;
  /** Whether more than its icons shows: the settings open a collapsed sidebar too. */
  open: boolean;
  toggle: () => void;
  /** Something in the sidebar was chosen: on a small screen, uncovers the terminal. */
  chosen: () => void;
}

/** Lets the visitor hide a sidebar that has more in it than WeTTY's own controls. */
export function useCollapse(sidebar: HTMLElement): Collapse {
  const [collapsed, setCollapsed] = useState(() => narrow() || recall(COLLAPSED_KEY) === 'true');
  const [settings, setSettings] = useState(settingsOpen);

  useLayoutEffect(
    () =>
      onSettings(() => {
        setSettings(settingsOpen());
      }),
    [],
  );
  useLayoutEffect(() => {
    sidebar.classList.toggle('collapsed', collapsed);
  }, [sidebar, collapsed]);
  // Leaves the sidebar as it was found: only its icons.
  useLayoutEffect(
    () => () => {
      sidebar.classList.add('collapsed');
    },
    [sidebar],
  );

  return {
    collapsed,
    open: !collapsed || settings,
    toggle: () => {
      const next = !collapsed || settingsOpen();
      closeSettings();
      setCollapsed(next);
      remember(COLLAPSED_KEY, String(next));
    },
    chosen: () => {
      if (narrow()) setCollapsed(true);
    },
  };
}
