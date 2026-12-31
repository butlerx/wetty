import type { JSX } from 'preact';

export interface NoticeProps {
  title: string;
  message: string;
  action: string;
  onAction: () => void;
  disabled?: boolean;
}

/** The one card WeTTY shows in place of a terminal: disconnected or empty. */
export function Notice({ title, message, action, onAction, disabled }: NoticeProps): JSX.Element {
  return (
    <div class="notice">
      <h1 class="notice-title">{title}</h1>
      <p class="notice-message" role="status">
        {message}
      </p>
      <button type="button" class="notice-action" disabled={disabled} onClick={onAction}>
        {action}
      </button>
    </div>
  );
}
