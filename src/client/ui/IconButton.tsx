import { ICONS, type IconName } from '../wetty/dom';
import type { JSX } from 'preact';

export function Icon({ name }: { name: IconName }): JSX.Element {
  return (
    <svg viewBox="0 0 16 16" class="icon" aria-hidden="true">
      <path d={ICONS[name]} />
    </svg>
  );
}

export interface IconButtonProps {
  icon: IconName;
  /** Names it for screen readers and in its hover tip. */
  label: string;
  onClick: () => void;
  class?: string;
  disabled?: boolean;
  /** Whether what it opens is open. */
  expanded?: boolean;
}

export function IconButton({ icon, label, onClick, class: extra, disabled, expanded }: IconButtonProps): JSX.Element {
  return (
    <button
      type="button"
      class={extra === undefined ? 'icon-button' : `icon-button ${extra}`}
      aria-label={label}
      aria-expanded={expanded}
      data-tip={label}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon name={icon} />
    </button>
  );
}
