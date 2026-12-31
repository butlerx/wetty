import type { Term } from '../index';
import type { Options } from '../options';

/** Uses new settings in `term`, and keeps them for every other terminal. False when it refuses them. */
export function applySettings(term: Term, options: Options): boolean {
  try {
    term.options = options.xterm;
    if (!options.wettyFitTerminal && options.xterm.cols != null && options.xterm.rows != null) {
      term.resize(options.xterm.cols, options.xterm.rows);
    }
    term.resizeTerm();
    localStorage.options = JSON.stringify(options, null, 2);
    window.dispatchEvent(new window.Event('wetty:options'));
    return true;
  } catch (error) {
    console.error('Configuration Error', error); // eslint-disable-line no-console
    return false;
  }
}
