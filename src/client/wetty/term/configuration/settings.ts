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
