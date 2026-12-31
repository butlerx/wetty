/** Building blocks shared by everything WeTTY draws around a terminal. */

/** Line icons on a 16 px grid, as the paths and circles of their SVG. */
export const ICONS = {
  chevron: 'M6 4l4 4-4 4',
  close: 'M4 4l8 8M12 4l-8 8',
  newSession:
    'M2 12.25v-8.5a1 1 0 0 1 1-1h3l1.5 1.75H13a1 1 0 0 1 1 1v6.75a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1zM8 6.75v4M6 8.75h4',
  plus: 'M8 3v10M3 8h10',
  prompt: 'M4 5l3 3-3 3M8.5 11H12',
  remove: 'M3 4.5h10M6.5 4.5V3h3v1.5M4.25 4.5l.6 8.5h6.3l.6-8.5',
  rename: 'M3 13l.6-2.6 7.2-7.2a1.4 1.4 0 0 1 2 2l-7.2 7.2z',
  restore: 'M13 7H9V3M9 7l4.5-4.5M3 9h4v4M7 9l-4.5 4.5',
  sidebar:
    'M3.25 2.75h9.5a1.5 1.5 0 0 1 1.5 1.5v7.5a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5v-7.5a1.5 1.5 0 0 1 1.5-1.5zM6 2.75v10.5',
  signOut: 'M6.5 2.75H3.75a1 1 0 0 0-1 1v8.5a1 1 0 0 0 1 1H6.5M10 5l3 3-3 3M13 8H6.5',
  splitDown:
    'M3.25 2.75h9.5a1.5 1.5 0 0 1 1.5 1.5v7.5a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5v-7.5a1.5 1.5 0 0 1 1.5-1.5zM1.75 8h12.5',
  splitRight:
    'M3.25 2.75h9.5a1.5 1.5 0 0 1 1.5 1.5v7.5a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5v-7.5a1.5 1.5 0 0 1 1.5-1.5zM8 2.75v10.5',
  user: 'M8 8a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5zM3 13.5c.6-2.4 2.6-3.6 5-3.6s4.4 1.2 5 3.6',
  zoom: 'M9.5 2.5h4v4M13.5 2.5L9 7M6.5 13.5h-4v-4M2.5 13.5L7 9',
} as const;

export type IconName = keyof typeof ICONS;

export function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export function icon(name: IconName): SVGSVGElement {
  const namespace = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(namespace, 'svg');
  svg.setAttribute('viewBox', '0 0 16 16');
  svg.setAttribute('class', 'icon');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(namespace, 'path');
  path.setAttribute('d', ICONS[name]);
  svg.append(path);
  return svg;
}

/** Names a control for screen readers and in its hover tip. */
export function describe(node: HTMLElement, label: string): void {
  node.setAttribute('aria-label', label);
  node.dataset.tip = label;
}

export function button(className: string, text: string, action: () => void): HTMLButtonElement {
  const node = element('button', className, text);
  node.type = 'button';
  node.addEventListener('click', action);
  return node;
}

/** A button that shows only an icon; its label is the hover tip. */
export function iconButton(name: IconName, label: string, action: () => void): HTMLButtonElement {
  const node = button('icon-button', '', action);
  node.append(icon(name));
  describe(node, label);
  return node;
}

/** Reorder children only when necessary, keeping terminal DOM intact on polls. */
export function children(parent: HTMLElement, next: HTMLElement[]): void {
  const wanted = new Set(next);
  for (const child of Array.from(parent.children)) if (!wanted.has(child as HTMLElement)) child.remove();
  next.forEach((child, index) => {
    if (parent.children[index] !== child) parent.insertBefore(child, parent.children[index] ?? null);
  });
}

export interface Notice {
  element: HTMLElement;
  show(title: string, message: string): void;
}

/** The one card WeTTY shows in place of a terminal: signed out, disconnected or empty. */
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
