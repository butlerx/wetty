import { useLayoutEffect, useRef, useState } from 'preact/hooks';

import { mountIn } from './mount';
import type { JSX } from 'preact';

const DELAY = 350;
const GAP = 6;

interface Tip {
  owner: HTMLElement;
  text: string;
}

/** Calls `show` with whatever the pointer or the keyboard rests on that has a `data-tip`, and with nothing after. */
function followTips(show: (tip: Tip | undefined) => void): () => void {
  let owner: HTMLElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const hide = (): void => {
    clearTimeout(timer);
    owner = undefined;
    show(undefined);
  };
  const enter = (event: Event): void => {
    const next = (event.target as Element | null)?.closest<HTMLElement>('[data-tip]') ?? undefined;
    if (next === owner) return;
    hide();
    // A touch has no hover: the tip would stay after the tap.
    if (next === undefined || (event as PointerEvent).pointerType === 'touch') return;
    owner = next;
    timer = setTimeout(() => {
      const text = next.dataset.tip;
      if (next.isConnected && text !== undefined) show({ owner: next, text });
    }, DELAY);
  };
  const focus = (event: Event): void => {
    if ((event.target as Element).matches(':focus-visible')) enter(event);
  };

  const target = document;
  const page = target.documentElement;
  target.addEventListener('pointerover', enter);
  target.addEventListener('focusin', focus);
  target.addEventListener('focusout', hide);
  target.addEventListener('pointerdown', hide, true);
  target.addEventListener('keydown', hide, true);
  page.addEventListener('pointerleave', hide);
  return () => {
    clearTimeout(timer);
    target.removeEventListener('pointerover', enter);
    target.removeEventListener('focusin', focus);
    target.removeEventListener('focusout', hide);
    target.removeEventListener('pointerdown', hide, true);
    target.removeEventListener('keydown', hide, true);
    page.removeEventListener('pointerleave', hide);
  };
}

/** Below what it describes, or above when there is no room, and always within the page. */
function placeBy(owner: HTMLElement, tip: HTMLElement): { left: string; top: string } {
  const anchor = owner.getBoundingClientRect();
  const { width, height } = tip.getBoundingClientRect();
  const { clientWidth, clientHeight } = document.documentElement;
  const left = Math.min(Math.max(anchor.left + (anchor.width - width) / 2, GAP), clientWidth - width - GAP);
  const below = anchor.bottom + GAP;
  const top = below + height > clientHeight ? anchor.top - height - GAP : below;
  return { left: `${String(left)}px`, top: `${String(top)}px` };
}

/** The name of the control in use, for those that show only an icon. */
function Tooltip(): JSX.Element {
  const [tip, setTip] = useState<Tip>();
  const [place, setPlace] = useState<{ left: string; top: string }>();
  const element = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => followTips(setTip), []);
  // Its size is known only once it has its text.
  useLayoutEffect(() => {
    if (tip !== undefined && element.current !== null) setPlace(placeBy(tip.owner, element.current));
  }, [tip]);
  // The control's own label already says this to a screen reader.
  return (
    <div ref={element} class="tooltip" aria-hidden="true" hidden={tip === undefined} style={place}>
      {tip?.text}
    </div>
  );
}

export const mountTooltip = (page: HTMLElement): (() => void) => mountIn(page, <Tooltip />);
