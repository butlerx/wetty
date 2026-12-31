import { button, element } from '../dom';

export interface Toast {
  element: HTMLElement;
  show(text: string, options?: { action?: { label: string; run: () => void }; lasts?: number }): void;
  clear(): void;
}

/** One line at the foot of the workspace, for what went wrong or can be undone. */
export function createToast(): Toast {
  const node = element('div', 'toast');
  const text = element('span', 'toast-text');
  text.setAttribute('role', 'status');
  node.append(text);
  node.hidden = true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let offered: HTMLButtonElement | undefined;

  function clear(): void {
    clearTimeout(timer);
    offered?.remove();
    offered = undefined;
    text.textContent = '';
    node.hidden = true;
  }

  return {
    element: node,
    clear,
    show(message, { action, lasts } = {}): void {
      clear();
      node.hidden = false;
      text.textContent = message;
      if (action !== undefined) {
        offered = button('toast-action', action.label, () => {
          clear();
          action.run();
        });
        node.append(offered);
      }
      if (lasts !== undefined) timer = setTimeout(clear, lasts);
    },
  };
}
