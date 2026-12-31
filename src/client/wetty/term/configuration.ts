import { settingsTarget, type SettingsTarget } from '../../state/settings';
import { copySelected, copyShortcut } from './configuration/clipboard';
import { applySettings, setOptions } from './configuration/settings';
import { loadOptions } from './load';
import type { Term } from './index';

/** Whether something happened in the settings, which are no part of the terminal. */
export const inSettings = (event: Event): boolean =>
  (event.target as Partial<Element> | null)?.closest?.('#options') != null;

/** Makes `term` the one that takes new settings, and copies what is selected in it. Returns how to stop. */
export function configureTerm(term: Term): () => void {
  try {
    setOptions(term, loadOptions());
  } catch {
    /* Do nothing */
  }

  const target: SettingsTarget = { apply: (options) => applySettings(term, options) };

  function copyOnMouseUp(event: MouseEvent): void {
    if (!inSettings(event) && term.hasSelection()) copySelected(term.getSelection());
  }

  settingsTarget.value = target;
  term.attachCustomKeyEventHandler(copyShortcut);
  document.addEventListener('mouseup', copyOnMouseUp, false);

  return function disposeConfiguration(): void {
    if (settingsTarget.value === target) settingsTarget.value = undefined;
    document.removeEventListener('mouseup', copyOnMouseUp, false);
  };
}
