import { disconnected } from '../state/page';
import { Notice } from './Notice';
import { mountIn } from './mount';
import type { JSX } from 'preact';

/** Over the page's one terminal once it is gone. A Rex pane has a card of its own. */
function Disconnected({ reload }: { reload: () => void }): JSX.Element | null {
  if (disconnected.value === undefined) return null;
  return (
    <div id="overlay">
      <Notice urgent title="Disconnected" message={disconnected.value} action="Reconnect" onAction={reload} />
    </div>
  );
}

export const mountDisconnected = (page: HTMLElement, reload: () => void): (() => void) =>
  mountIn(page, <Disconnected reload={reload} />);
