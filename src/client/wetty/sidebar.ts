import { describe, iconButton } from './dom';

const NARROW = 700;
const COLLAPSED_KEY = 'wetty:sidebar-collapsed';

export function closeSettings(): void {
  document.getElementById('options')?.classList.remove('opened');
}

const settingsOpen = (): boolean => document.getElementById('options')?.classList.contains('opened') ?? false;

function remembered(): boolean {
  try {
    return window.localStorage.getItem(COLLAPSED_KEY) === 'true';
  } catch {
    return false;
  }
}

export interface Collapse {
  toggle: HTMLButtonElement;
  /** Something in the sidebar was chosen: on a small screen, uncovers the terminal. */
  chosen(): void;
  /** Leaves the sidebar as it was found: only its icons. */
  dispose(): void;
}

/**
 * Lets the visitor hide a sidebar that has more in it than WeTTY's own controls. The styles also
 * open a hidden one while it shows the settings.
 */
export function createCollapse(sidebar: HTMLElement, changed: () => void): Collapse {
  const narrow = (): boolean => window.innerWidth < NARROW;
  let collapsed = narrow() || remembered();

  const toggle = iconButton('sidebar', 'Hide sidebar', () => {
    collapsed = !collapsed || settingsOpen();
    closeSettings();
    show();
    changed();
    try {
      window.localStorage.setItem(COLLAPSED_KEY, String(collapsed));
    } catch {
      // Without storage it is only forgotten.
    }
  });

  function show(): void {
    sidebar.classList.toggle('collapsed', collapsed);
    const open = !collapsed || settingsOpen();
    describe(toggle, open ? 'Hide sidebar' : 'Show sidebar');
    toggle.setAttribute('aria-expanded', String(open));
  }

  const settings = document.getElementById('options');
  const observer = new window.MutationObserver(show);
  if (settings !== null) observer.observe(settings, { attributeFilter: ['class'] });
  show();
  return {
    toggle,
    chosen(): void {
      if (!narrow()) return;
      collapsed = true;
      show();
      changed();
    },
    dispose(): void {
      observer.disconnect();
      sidebar.classList.add('collapsed');
    },
  };
}
