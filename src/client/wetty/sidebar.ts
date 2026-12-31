import { describe, element, iconButton } from './dom';

const NARROW = 700;
const COLLAPSED_KEY = 'wetty:sidebar-collapsed';
const WIDTH_KEY = 'wetty:sidebar-width';
/** Pixels. The styles have the same default. */
const WIDTH = { min: 200, usual: 320, max: 600 };
const STEP = 16;

export function closeSettings(): void {
  document.getElementById('options')?.classList.remove('opened');
}

const settingsOpen = (): boolean => document.getElementById('options')?.classList.contains('opened') ?? false;

function recall(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function remember(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Without storage it is only forgotten.
  }
}

/** Calls `show` now, and whenever the settings open or close. Returns how to stop. */
function onSettings(show: () => void): () => void {
  const settings = document.getElementById('options');
  const observer = new window.MutationObserver(show);
  if (settings !== null) observer.observe(settings, { attributeFilter: ['class'] });
  show();
  return () => {
    observer.disconnect();
  };
}

function describeToggle(toggle: HTMLElement, open: boolean): void {
  describe(toggle, open ? 'Hide sidebar' : 'Show sidebar');
  toggle.setAttribute('aria-expanded', String(open));
}

/** Lets the visitor drag the sidebar's edge, or move it with the arrow keys. A double click undoes that. */
export function installResize(sidebar: HTMLElement): void {
  const edge = element('div', 'sidebar-edge');
  edge.tabIndex = 0;
  edge.setAttribute('role', 'separator');
  edge.setAttribute('aria-orientation', 'vertical');
  edge.setAttribute('aria-label', 'Resize sidebar');
  edge.setAttribute('aria-valuemin', String(WIDTH.min));
  edge.setAttribute('aria-valuemax', String(WIDTH.max));
  let width = WIDTH.usual;

  function resize(next: number): void {
    width = Math.round(Math.min(Math.max(next, WIDTH.min), WIDTH.max));
    sidebar.style.setProperty('--sidebar-width', `${String(width)}px`);
    edge.setAttribute('aria-valuenow', String(width));
  }
  const settle = (): void => {
    remember(WIDTH_KEY, String(width));
  };

  edge.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    edge.setPointerCapture(event.pointerId);
    edge.classList.add('dragging');
    // The styles may show it narrower than it was set.
    const from = event.clientX - sidebar.getBoundingClientRect().width;
    const move = (next: PointerEvent): void => {
      resize(next.clientX - from);
    };
    const stop = (): void => {
      edge.removeEventListener('pointermove', move);
      edge.removeEventListener('lostpointercapture', stop);
      edge.classList.remove('dragging');
      settle();
    };
    edge.addEventListener('pointermove', move);
    edge.addEventListener('lostpointercapture', stop);
  });
  edge.addEventListener('keydown', (event) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    resize(width + (event.key === 'ArrowRight' ? STEP : -STEP));
    settle();
  });
  edge.addEventListener('dblclick', () => {
    resize(WIDTH.usual);
    settle();
  });
  resize(Number(recall(WIDTH_KEY)) || WIDTH.usual);
  sidebar.append(edge);
}

/** The top of a sidebar that has only WeTTY's own controls: opening it shows the settings. */
export function createSettingsBar(sidebar: HTMLElement): { dispose(): void } {
  const toggle = iconButton('sidebar', 'Show sidebar', () => {
    document.getElementById('options-toggle')?.click();
  });
  const bar = element('div', 'sidebar-bar');
  bar.append(toggle);
  sidebar.prepend(bar);
  const stop = onSettings(() => {
    describeToggle(toggle, settingsOpen());
  });
  return {
    dispose(): void {
      stop();
      bar.remove();
    },
  };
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
  let collapsed = narrow() || recall(COLLAPSED_KEY) === 'true';

  const toggle = iconButton('sidebar', 'Hide sidebar', () => {
    collapsed = !collapsed || settingsOpen();
    closeSettings();
    show();
    changed();
    remember(COLLAPSED_KEY, String(collapsed));
  });

  function show(): void {
    sidebar.classList.toggle('collapsed', collapsed);
    describeToggle(toggle, !collapsed || settingsOpen());
  }

  const stop = onSettings(show);
  return {
    toggle,
    chosen(): void {
      if (!narrow()) return;
      collapsed = true;
      show();
      changed();
    },
    dispose(): void {
      stop();
      sidebar.classList.add('collapsed');
    },
  };
}
