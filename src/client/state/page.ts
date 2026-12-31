/** What the page shows around a terminal, whichever backend it has. */
import { signal } from '@preact/signals';

import { settingsTarget } from './settings';

/** What WeTTY's own controls open in the sidebar, one at a time. */
export type Panel = 'settings' | 'keys';

export const panel = signal<Panel | undefined>(undefined);

/** Whether the page is a single PTY or SSH terminal, with nothing else to put in the sidebar. */
export const plainTerminal = signal(false);

/** Who is signed in, when WeTTY knows, and how to end that. */
export const visitor = signal<{ name: string; signOut: () => void } | undefined>(undefined);

/** What on-screen keys need of a terminal. */
export interface KeyTarget {
  focus(): void;
  input(data: string, wasUserInput?: boolean): void;
}

/** The terminal that on-screen keys go to. */
export const terminalInUse = signal<KeyTarget | undefined>(undefined);

/** Lets go of `terminal`, unless another has taken its place. */
export function releaseTerminal(terminal: KeyTarget | undefined): void {
  if (terminalInUse.value === terminal) terminalInUse.value = undefined;
}

/** What the card says that signs a visitor in, and whether that is under way. */
export const signInCard = signal({ title: '', message: '', busy: false });

/** Why the page's one terminal is gone, while it is. */
export const disconnected = signal<string | undefined>(undefined);

/** Settings open only while there is a terminal to try them. */
export function togglePanel(name: Panel): void {
  if (name === 'settings' && panel.value !== name && settingsTarget.value === undefined) return;
  panel.value = panel.value === name ? undefined : name;
}

export function closeSettings(): void {
  if (panel.value === 'settings') panel.value = undefined;
}

/** Back to a page with no terminal. */
export function resetPage(): void {
  panel.value = undefined;
  plainTerminal.value = false;
  visitor.value = undefined;
  disconnected.value = undefined;
  terminalInUse.value = undefined;
}
