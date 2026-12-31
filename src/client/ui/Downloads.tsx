import { useLayoutEffect, useState } from 'preact/hooks';

import { dismissDownload, downloads, type Download } from '../state/downloads';
import { mountIn } from './mount';
import type { JSX } from 'preact';

const SHOWN_FOR = 10_000;

/** A link to one file. It goes by itself, though not from under the pointer or the keyboard. */
function DownloadLink({ id, name, url }: Download): JSX.Element {
  const [inUse, setInUse] = useState(false);
  useLayoutEffect(() => {
    if (inUse) return undefined;
    const timer = setTimeout(() => {
      dismissDownload(id);
    }, SHOWN_FOR);
    return () => {
      clearTimeout(timer);
    };
  }, [id, inUse]);
  const use = (): void => {
    setInUse(true);
  };
  const leave = (): void => {
    setInUse(false);
  };
  return (
    <div class="download" onPointerEnter={use} onPointerLeave={leave} onFocusIn={use} onFocusOut={leave}>
      Download ready:{' '}
      <a href={url} target="_blank" download={name}>
        {name}
      </a>
    </div>
  );
}

function Downloads(): JSX.Element {
  return (
    <div class="downloads" role="status">
      {downloads.value.map((download) => (
        <DownloadLink key={download.id} {...download} />
      ))}
    </div>
  );
}

export const mountDownloads = (page: HTMLElement): (() => void) => mountIn(page, <Downloads />);
