import type { Options, XTerm } from './options';

/** The background is the page's own, `--background` in tokens.scss. */
export const defaultOptions: Options = {
  xterm: { fontSize: 14, theme: { background: '#0a0d14' } },
  wettyVoid: 0,
  wettyFitTerminal: true,
};

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/** The saved options, with the defaults for what is missing or can't be read. */
export function loadOptions(): Options {
  try {
    const saved: unknown = JSON.parse((localStorage.options as string | undefined) ?? 'null');
    if (!isRecord(saved)) return defaultOptions;
    return {
      ...defaultOptions,
      ...saved,
      xterm: isRecord(saved.xterm) ? (saved.xterm as XTerm) : defaultOptions.xterm,
    };
  } catch {
    return defaultOptions;
  }
}
