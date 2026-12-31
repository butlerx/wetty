const DELAY = 350;
const GAP = 6;

/** Shows the `data-tip` of whatever the pointer or the keyboard is on. */
export function installTooltips(target: Document = document): void {
  const tip = target.createElement('div');
  tip.className = 'tooltip';
  // The control's own label already says this to a screen reader.
  tip.setAttribute('aria-hidden', 'true');
  tip.hidden = true;
  target.body.append(tip);
  let owner: HTMLElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function hide(): void {
    clearTimeout(timer);
    owner = undefined;
    tip.hidden = true;
  }

  function show(): void {
    const text = owner?.dataset.tip;
    if (owner?.isConnected !== true || text === undefined) return;
    tip.textContent = text;
    tip.hidden = false;
    const anchor = owner.getBoundingClientRect();
    const { width, height } = tip.getBoundingClientRect();
    const { clientWidth, clientHeight } = target.documentElement;
    const left = Math.min(Math.max(anchor.left + (anchor.width - width) / 2, GAP), clientWidth - width - GAP);
    const below = anchor.bottom + GAP;
    tip.style.left = `${String(left)}px`;
    tip.style.top = `${String(below + height > clientHeight ? anchor.top - height - GAP : below)}px`;
  }

  function enter(event: Event): void {
    const next = (event.target as Element | null)?.closest<HTMLElement>('[data-tip]') ?? undefined;
    if (next === owner) return;
    hide();
    // A touch has no hover: the tip would stay after the tap.
    if (next === undefined || (event as PointerEvent).pointerType === 'touch') return;
    owner = next;
    timer = setTimeout(show, DELAY);
  }

  target.addEventListener('pointerover', enter);
  target.addEventListener('focusin', (event) => {
    if ((event.target as Element).matches(':focus-visible')) enter(event);
  });
  target.addEventListener('focusout', hide);
  target.addEventListener('pointerdown', hide, true);
  target.addEventListener('keydown', hide, true);
  target.documentElement.addEventListener('pointerleave', hide);
}
