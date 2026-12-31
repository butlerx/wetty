import { render, type JSX } from 'preact';
import { useLayoutEffect, useRef } from 'preact/hooks';

export interface PlainTerminalProps {
  /** Opens a terminal in the element it is given. Returns how to close it. */
  open: (container: HTMLElement) => () => void;
}

/** The page's one PTY or SSH terminal, which lives as long as this does. */
function PlainTerminal({ open }: PlainTerminalProps): JSX.Element {
  const container = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => (container.current === null ? undefined : open(container.current)), [open]);
  return <div id="terminal" ref={container} />;
}

export function mountTerminal(root: HTMLElement, open: PlainTerminalProps['open']): () => void {
  render(<PlainTerminal open={open} />, root);
  return () => {
    render(null, root);
  };
}
