import { render, type ComponentChild } from 'preact';

/** Draws at the top of `parent`, beside whatever else is in it. Returns how to undo that. */
export function mountIn(parent: HTMLElement, content: ComponentChild): () => void {
  const mount = document.createElement('div');
  mount.className = 'mount';
  parent.prepend(mount);
  render(content, mount);
  return () => {
    render(null, mount);
    mount.remove();
  };
}
