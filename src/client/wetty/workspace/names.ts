import { isGeneratedLabel, labelOr, type PaneSummary } from './types';

export interface Name {
  label: string;
  /** A dimmer second name, such as the folder. */
  hint?: string;
  /** Whether somebody chose the label, so it no longer follows what runs there. */
  given?: boolean;
}

/** A pane goes by its program's title, else by the program, with its folder beside it. */
export function paneName(summary: PaneSummary | undefined, label?: string | null): Name {
  const name = labelOr(summary?.title, labelOr(summary?.program, labelOr(label, 'Terminal')));
  const folder = labelOr(summary?.folder, '');
  // A shell's title often has the folder already.
  return { label: name, hint: folder === '' || name.includes(folder) ? undefined : folder };
}

/** A tab goes by the name somebody gave it, else by its focused pane. */
export function tabName(label: string | null | undefined, pane: Name | undefined, index: number): Name {
  if (label?.trim() && !isGeneratedLabel(label)) return { label, hint: pane?.label, given: true };
  return pane ?? { label: `Tab ${String(index + 1)}` };
}

/** A session goes by the name somebody gave it, else by the first of its folders that isn't the home folder. */
export function sessionName(label: string | undefined, unnamed: boolean, folders: (string | null | undefined)[]): Name {
  const name = labelOr(label, 'Session');
  if (!unnamed) return { label: name, given: true };
  const folder = folders.find((path) => path?.trim() && path !== '~');
  return { label: labelOr(folder?.split('/').pop(), folder ?? name) };
}
