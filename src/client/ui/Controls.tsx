import { useLayoutEffect } from 'preact/hooks';

import { closeSettings, panel, plainTerminal, togglePanel, visitor } from '../state/page';
import { settingsTarget } from '../state/settings';
import { ctrlArmed, listenForCtrl, pressKey, toggleCtrl } from '../wetty/term/controls';
import { IconButton } from './IconButton';
import { ResizeEdge } from './ResizeEdge';
import { Settings } from './Settings';
import { mountIn } from './mount';
import type { JSX } from 'preact';

const toggleSettings = (): void => {
  togglePanel('settings');
};

/** The top of a sidebar that has only WeTTY's own controls: opening it shows the settings. */
function SettingsBar(): JSX.Element {
  const open = panel.value === 'settings';
  return (
    <div class="sidebar-bar">
      <IconButton
        icon="sidebar"
        label={open ? 'Hide sidebar' : 'Show sidebar'}
        expanded={open}
        disabled={!open && settingsTarget.value === undefined}
        onClick={toggleSettings}
      />
    </div>
  );
}

function Key({ name, sends, children }: { name?: string; sends: string; children: string }): JSX.Element {
  return (
    <button
      type="button"
      class={name === 'Down' ? 'down' : undefined}
      aria-label={name}
      onClick={() => {
        pressKey(sends);
      }}
    >
      {children}
    </button>
  );
}

/** The keys a touch keyboard lacks. */
function Keys(): JSX.Element {
  useLayoutEffect(listenForCtrl, []);
  return (
    <div id="functions">
      <div class={panel.value === 'keys' ? 'onscreen-buttons active' : 'onscreen-buttons'}>
        <Key sends={'\x1B'}>Esc</Key>
        <Key sends={'\x09'}>Tab</Key>
        <button
          id="onscreen-ctrl"
          type="button"
          class={ctrlArmed.value ? 'active' : undefined}
          aria-pressed={ctrlArmed.value}
          onClick={toggleCtrl}
        >
          Ctrl
        </button>
        <Key name="Left" sends={'\x1B[D'}>
          ◀
        </Key>
        <Key name="Up" sends={'\x1B[A'}>
          ▲
        </Key>
        <Key name="Right" sends={'\x1B[C'}>
          ▶
        </Key>
        <Key name="Down" sends={'\x1B[B'}>
          ▼
        </Key>
      </div>
    </div>
  );
}

/** What the sidebar has whichever backend the page uses. */
function Controls({ aside }: { aside: HTMLElement }): JSX.Element {
  const settings = panel.value === 'settings';
  const signedIn = visitor.value;
  // Without a terminal a change would be neither used nor kept.
  const ready = settingsTarget.value !== undefined;
  useLayoutEffect(() => {
    if (!ready) closeSettings();
  }, [ready]);
  return (
    <>
      {plainTerminal.value && <SettingsBar />}
      <div id="options" class={settings ? 'opened' : undefined}>
        {settings && <Settings />}
      </div>
      <Keys />
      <div id="controls" class="sidebar-bar" role="group" aria-label="Terminal controls">
        <IconButton
          id="options-toggle"
          icon="settings"
          label="Settings"
          expanded={settings}
          disabled={!settings && !ready}
          onClick={toggleSettings}
        />
        <IconButton
          id="keyboard-toggle"
          icon="keyboard"
          label="On-screen keys"
          expanded={panel.value === 'keys'}
          onClick={() => {
            togglePanel('keys');
          }}
        />
        {signedIn !== undefined && (
          <IconButton icon="signOut" label={`Sign out ${signedIn.name}`} onClick={signedIn.signOut} />
        )}
      </div>
      <ResizeEdge aside={aside} />
    </>
  );
}

/** Puts WeTTY's own controls in the page's sidebar. */
export const mountControls = (aside: HTMLElement): (() => void) => mountIn(aside, <Controls aside={aside} />);
