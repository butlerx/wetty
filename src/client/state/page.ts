/** What the page shows around a terminal, whichever backend it has. */
import { signal } from '@preact/signals';

import { settingsTarget } from './settings';

/** What WeTTY's own controls open in the sidebar, one at a time. */
export type Panel = 'settings' | 'keys';

export const panel = signal<Panel | undefined>(undefined);

/** Settings open only while there is a terminal to try them. */
export function togglePanel(name: Panel): void {
  if (name === 'settings' && panel.value !== name && settingsTarget.value === undefined) return;
  panel.value = panel.value === name ? undefined : name;
}

export function closeSettings(): void {
  if (panel.value === 'settings') panel.value = undefined;
}
