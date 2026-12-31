import { defaultOptions, loadOptions } from '../load';
import type { Term } from '../index';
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

/** Uses new settings in `term`, and keeps them for every other terminal. False when it refuses them. */
export function applySettings(term: Term, options: Options): boolean {
  try {
    setOptions(term, options);
    // Saved first: whether the terminal fits the page is read from there.
    localStorage.options = JSON.stringify(options, null, 2);
    term.resizeTerm();
    window.dispatchEvent(new window.Event('wetty:options'));
    return true;
  } catch (error) {
    console.error('Configuration Error', error); // eslint-disable-line no-console
    return false;
  }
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
