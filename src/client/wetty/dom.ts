/** What the sign-in card is made of. */

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export interface Notice {
  element: HTMLElement;
  show(title: string, message: string): void;
}

/** The card of `ui/Notice`, for the page before anyone is signed in. */
export function notice(tag: 'div' | 'form', action: HTMLButtonElement): Notice {
  const card = element(tag, 'notice');
  const heading = element('h1', 'notice-title');
  const text = element('p', 'notice-message');
  text.setAttribute('role', 'status');
  action.className = 'notice-action';
  card.append(heading, text, action);
  return {
    element: card,
    show(title, message): void {
      heading.textContent = title;
      text.textContent = message;
    },
  };
}
