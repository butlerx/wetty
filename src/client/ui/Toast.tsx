import type { Workspace } from '../state/workspace';
import type { JSX } from 'preact';

/** One line at the foot of the workspace, for what went wrong or can be undone. */
export function Toast({ workspace }: { workspace: Workspace }): JSX.Element {
  const message = workspace.message.value;
  return (
    <div class="toast" hidden={message === undefined}>
      <span class="toast-text" role="status">
        {message?.text}
      </span>
      {message?.undo !== undefined && (
        <button type="button" class="toast-action" onClick={message.undo}>
          Undo
        </button>
      )}
    </div>
  );
}
