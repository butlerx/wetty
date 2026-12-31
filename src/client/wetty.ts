import '../assets/scss/styles.scss';

import { mountAuth, VisitAuth } from './wetty/auth';
import { disconnect } from './wetty/disconnect';
import { overlay, terminal as terminalElement } from './wetty/disconnect/elements';
import { verifyPrompt } from './wetty/disconnect/verify';
import { iconButton, notice } from './wetty/dom';
import { FileDownloader } from './wetty/download';
import { responseError } from './wetty/errors';
import { FlowControlClient } from './wetty/flowcontrol';
import { mobileKeyboard } from './wetty/mobile';
import { Notifier } from './wetty/notifications';
import './wetty/serviceWorker';
import { createSettingsBar, installResize } from './wetty/sidebar';
import { setOptions } from './wetty/term/configuration/settings';
import { terminal, type Term } from './wetty/term/index';
import { loadOptions } from './wetty/term/load';
import { createSessionController } from './wetty/term/session';
import { resetTitle } from './wetty/title';
import { installTooltips } from './wetty/tooltip';
import { AUTH_REQUIRED, browserEnvironment, connect, isDropped, transportMode } from './wetty/transport';
import { mountWorkspace, type WorkspacePane } from './wetty/workspace';
import { createRetries } from './wetty/workspace/retries';

installTooltips();

const root = document.getElementById('app');
/** The page's sidebar: settings, on-screen keys and sign out, and a Rex workspace's sessions. */
const sidebar = document.getElementById('sidebar');
const controls = document.getElementById('controls');
if (sidebar !== null) installResize(sidebar);
let signOut: HTMLButtonElement | undefined;
const notifier = new Notifier();
// From the server: a base path may itself look like `/ssh/<user>`.
const base = document.body.dataset.base ?? '';
const mode = transportMode(document.body.dataset.transport);
let disposeUI: (() => void) | undefined;
let unloading = false;
const auth = new VisitAuth(base, window.fetch.bind(window), () => {
  showLogin(false);
});

function beforeUnloadHandler(event: BeforeUnloadEvent): void {
  verifyPrompt(event);
}

function clearUI(): void {
  disposeUI?.();
  disposeUI = undefined;
  window.wetty_term = undefined;
  document.body.removeAttribute('data-authenticated');
  document.getElementById('options')?.classList.remove('opened');
  document.querySelector('#functions .onscreen-buttons')?.classList.remove('active');
  if (overlay !== null) overlay.hidden = true;
  signOut?.remove();
  signOut = undefined;
  resetTitle();
}

/** Gives what surrounds a terminal the terminal's own background. */
function paint(surround: HTMLElement | null | undefined, term: Term | undefined): void {
  const background = (term?.options.theme?.background ?? '').trim();
  surround?.style.setProperty('--pane', background || null);
}

function createPane(container: HTMLElement, sessionId: string, blockId: string): WorkspacePane {
  const retries = createRetries();
  const retry = document.createElement('button');
  retry.type = 'button';
  retry.textContent = 'Reconnect';
  retry.addEventListener('click', () => {
    retries.reset();
    begin();
  });
  const card = notice('div', retry);
  card.element.hidden = true;
  container.after(card.element);
  let term: Term | undefined;
  let socket: ReturnType<typeof connect> | undefined;
  let controller: ReturnType<typeof createSessionController> | undefined;
  let active = false;
  let disposed = false;
  let disconnected = false;
  let wantsFocus = false;
  const observer = new ResizeObserver(() => {
    term?.resizeTerm();
  });
  observer.observe(container);

  // Another pane's settings are this one's too.
  function onOptions(): void {
    if (term === undefined) return;
    if (!active) {
      setOptions(term, loadOptions());
      term.resizeTerm();
    }
    paint(container.parentElement, term);
  }
  window.addEventListener('wetty:options', onOptions);

  function lost(reason?: string): void {
    if (disposed) return;
    socket?.close?.();
    if (reason === AUTH_REQUIRED) {
      auth.expire();
      return;
    }
    disconnected = true;
    card.show('Disconnected', reason ?? 'The connection was lost. What runs in this pane keeps running.');
    card.element.hidden = false;
  }

  function begin(): void {
    if (disposed || auth.token === undefined) return;
    controller?.dispose();
    socket?.close?.();
    disconnected = false;
    retries.started();
    card.element.hidden = true;
    const connection = connect(base, mode, browserEnvironment(), { token: auth.token, sessionId, blockId });
    socket = connection;
    // Before the session hears of it and reports the pane lost.
    connection.on('connect', () => {
      retries.connected();
    });
    connection.on('disconnect', (reason) => {
      retries.ended(isDropped(reason));
    });
    controller = createSessionController({
      socket: connection,
      windowTarget: { addEventListener: () => undefined, removeEventListener: () => undefined },
      beforeUnloadHandler: () => undefined,
      createTerminal: () => {
        term = terminal(connection, notifier, container);
        paint(container.parentElement, term);
        if (active && term !== undefined) {
          term.activate();
          window.wetty_term = term;
          if (wantsFocus) term.focus();
        }
        wantsFocus = false;
        return term;
      },
      createFileDownloader: () => new FileDownloader(),
      createFlowControl: () => new FlowControlClient(),
      enableMobileKeyboard: () => {
        mobileKeyboard(container);
      },
      showConnected: () => {
        card.element.hidden = true;
      },
      showDisconnected: lost,
      setTerminalReference: () => undefined,
      clearTerminalReference: (reference) => {
        if (window.wetty_term === reference) window.wetty_term = undefined;
        term = undefined;
      },
    });
  }

  begin();
  return {
    element: container,
    activate(value): void {
      active = value;
      if (disposed || term === undefined) return;
      if (active) {
        term.activate();
        window.wetty_term = term;
      } else {
        term.deactivate();
        if (window.wetty_term === term) window.wetty_term = undefined;
      }
    },
    fit(): void {
      term?.resizeTerm();
    },
    focus(): void {
      wantsFocus = term === undefined;
      term?.focus();
    },
    reconnect(): void {
      if (disconnected) begin();
    },
    retry(): void {
      if (disconnected && retries.due()) begin();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      observer.disconnect();
      controller?.dispose();
      socket?.close?.();
      window.removeEventListener('wetty:options', onOptions);
      card.element.remove();
    },
  };
}

/** Opens a PTY or SSH terminal; `token` is the visit's, when WeTTY signs visitors in. */
function openTerminal(token?: string): void {
  if (terminalElement !== null) terminalElement.hidden = false;
  document.body.setAttribute('data-authenticated', 'true');
  const socket = connect(base, mode, browserEnvironment(), { token });
  let opened: Term | undefined;
  const page = root?.parentElement;
  const onOptions = (): void => {
    paint(page, opened);
  };
  window.addEventListener('wetty:options', onOptions);
  const controller = createSessionController({
    socket,
    windowTarget: window,
    beforeUnloadHandler,
    createTerminal: () => {
      opened = terminal(socket, notifier);
      onOptions();
      return opened;
    },
    createFileDownloader: () => new FileDownloader(),
    createFlowControl: () => new FlowControlClient(),
    enableMobileKeyboard: () => {
      mobileKeyboard();
    },
    showConnected: () => {
      if (overlay !== null) overlay.hidden = true;
    },
    showDisconnected: (reason) => {
      socket.close?.();
      if (token !== undefined && reason === AUTH_REQUIRED) auth.expire();
      else disconnect(reason);
    },
    setTerminalReference: (term) => {
      window.wetty_term = term;
    },
    clearTerminalReference: (term) => {
      if (window.wetty_term === term) window.wetty_term = undefined;
    },
  });
  const bar = sidebar === null ? undefined : createSettingsBar(sidebar);
  // The sidebar beside it opens and closes too, not only the window.
  const observer = new ResizeObserver(() => {
    window.dispatchEvent(new Event('resize'));
  });
  if (terminalElement !== null) observer.observe(terminalElement);
  disposeUI = () => {
    window.removeEventListener('wetty:options', onOptions);
    page?.style.removeProperty('--pane');
    observer.disconnect();
    bar?.dispose();
    controller.dispose();
    socket.close?.();
    terminalElement?.replaceChildren();
  };
}

async function openVisit(): Promise<void> {
  const response = await auth.request('/backend');
  if (!response.ok) throw await responseError(response, 'Backend unavailable');
  const backend = (await response.json()) as { backend: string; username: string };
  if (root === null || auth.token === undefined || unloading) return;
  if (!['pty', 'ssh', 'rex'].includes(backend.backend)) throw new Error('Unsupported backend');
  clearUI();
  signOut = iconButton('signOut', `Sign out ${backend.username}`, () => {
    void auth.logout().catch(() => {
      const message = root.querySelector('[role="status"]');
      if (message !== null) {
        message.textContent = "You are signed out here, but WeTTY couldn't be told. The visit ends by itself.";
      }
    });
  });
  controls?.append(signOut);
  const host = document.createElement('div');
  host.className = 'visit-content';
  root.replaceChildren(host);
  document.body.setAttribute('data-authenticated', 'true');
  if (backend.backend === 'rex') {
    if (sidebar === null) throw new Error('Sidebar missing');
    // Leaving needs no warning: Rex keeps everything running.
    const workspace = mountWorkspace(host, auth, createPane, {
      account: backend.username,
      sidebar,
    });
    disposeUI = () => {
      workspace.dispose();
    };
    return;
  }
  if (terminalElement === null) throw new Error('Terminal container missing');
  host.append(terminalElement);
  openTerminal(auth.token);
}

function showLogin(autoConnect: boolean): void {
  clearUI();
  if (root !== null && !unloading) disposeUI = mountAuth(root, auth, openVisit, autoConnect);
}

// Without sign-in the terminal opens straight away: its own login asks who the visitor is.
if (document.body.dataset.auth === 'proxy') {
  window.addEventListener('pagehide', () => {
    unloading = true;
    clearUI();
    auth.clear();
  });
  // A BFCache restore is a new visit too; it never reuses an old credential.
  window.addEventListener('pageshow', (event) => {
    if (event.persisted) {
      unloading = false;
      showLogin(true);
    }
  });
  showLogin(true);
} else {
  openTerminal();
}
