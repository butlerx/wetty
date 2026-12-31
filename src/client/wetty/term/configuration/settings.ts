import { defaultOptions, loadOptions } from '../load';
import type { Options } from '../options';
import type { Terminal } from '@xterm/xterm';

/** Gives `term` the options. xterm.js refuses a size among them, so that is set apart, unless the page decides it. */
export function setOptions(
  term: Pick<Terminal, 'cols' | 'options' | 'resize' | 'rows'>,
  { xterm: { cols = 0, rows = 0, ...options }, wettyFitTerminal }: Options,
): void {
  term.options = options;
  // One that is missing, or still being typed, stays as it is.
  if (!wettyFitTerminal) term.resize(cols > 0 ? cols : term.cols, rows > 0 ? rows : term.rows);
}

/** Gives a new terminal the saved options, or the defaults when it refuses them: it has to open for them to be changed. */
export function restoreOptions(term: Parameters<typeof setOptions>[0]): void {
  try {
    setOptions(term, loadOptions());
  } catch (error) {
    console.error('Configuration Error', error); // eslint-disable-line no-console
    setOptions(term, defaultOptions);
  }
}
