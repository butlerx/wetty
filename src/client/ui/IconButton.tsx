import { ICONS, type IconName } from './icons';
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
  id?: string;
  class?: string;
  disabled?: boolean;
  /** Whether what it opens is open. */
  expanded?: boolean;
}

export function IconButton(props: IconButtonProps): JSX.Element {
  const { icon, label, onClick, id, class: extra, disabled, expanded } = props;
  return (
    <button
      id={id}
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
