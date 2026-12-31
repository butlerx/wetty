import { signal } from '@preact/signals';

import { terminalInUse } from '../../state/page';
import { inSettings } from './configuration';

/** Whether the on-screen Ctrl is held, until the next key. */
export const ctrlArmed = signal(false);

let backspaceTimer: ReturnType<typeof setTimeout> | undefined;

function cancelBackspace(): void {
  clearTimeout(backspaceTimer);
  backspaceTimer = undefined;
}

/** For a terminal that is no longer in use. */
export function resetControls(): void {
  cancelBackspace();
  ctrlArmed.value = false;
}

export function toggleCtrl(): void {
  ctrlArmed.value = !ctrlArmed.value;
  terminalInUse.value?.focus();
}

/** Sends the terminal in use what an on-screen key stands for. */
export function pressKey(data: string): void {
  ctrlArmed.value = false;
  terminalInUse.value?.input(data, false);
  terminalInUse.value?.focus();
}

function onKeyUp(event: KeyboardEvent): void {
  if (!ctrlArmed.value || inSettings(event)) return;
  ctrlArmed.value = false;
  if (!/^[a-zA-Z0-9]$/.test(event.key)) return;
  const term = terminalInUse.value;
  term?.input(String.fromCharCode(event.key.toUpperCase().charCodeAt(0) - 64), false);
  // The key itself was typed as well.
  cancelBackspace();
  backspaceTimer = setTimeout(() => {
    backspaceTimer = undefined;
    if (terminalInUse.value === term) term?.input('\x7F', true);
  }, 100);
}

/** Turns the next key into its control character while Ctrl is held. Returns how to stop. */
export function listenForCtrl(): () => void {
  const target = document;
  target.addEventListener('keyup', onKeyUp);
  return () => {
    target.removeEventListener('keyup', onKeyUp);
    resetControls();
  };
}
