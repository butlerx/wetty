import { dom, library } from '@fortawesome/fontawesome-svg-core';
import { faCogs, faKeyboard } from '@fortawesome/free-solid-svg-icons';

import '../assets/scss/styles.scss';

import { mountAuth, VisitAuth } from './wetty/auth';
import { disconnect } from './wetty/disconnect';
import { overlay, terminal as terminalElement } from './wetty/disconnect/elements';
import { verifyPrompt } from './wetty/disconnect/verify';
import { FileDownloader } from './wetty/download';
import { responseError } from './wetty/errors';
import { FlowControlClient } from './wetty/flowcontrol';
import { mobileKeyboard } from './wetty/mobile';
import { Notifier } from './wetty/notifications';
import './wetty/serviceWorker';
import { terminal, type Term } from './wetty/term/index';
import { createSessionController } from './wetty/term/session';
import { resetTitle } from './wetty/title';
import { AUTH_REQUIRED, browserEnvironment, connect, transportMode } from './wetty/transport';
import { mountWorkspace, type WorkspacePane } from './wetty/workspace';

library.add(faCogs, faKeyboard);
dom.watch();

const root = document.getElementById('app');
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
  if (overlay !== null) overlay.style.display = 'none';
  resetTitle();
}

function createPane(container: HTMLElement, sessionId: string, blockId: string): WorkspacePane {
  const status = document.createElement('p');
  status.className = 'workspace-pane-status';
  status.setAttribute('role', 'status');
  container.before(status);
  let term: Term | undefined;
  let socket: ReturnType<typeof connect> | undefined;
  let controller: ReturnType<typeof createSessionController> | undefined;
  let active = false;
  let disposed = false;
  let disconnected = false;
  const observer = new ResizeObserver(() => {
    term?.resizeTerm();
  });
  observer.observe(container);

  function lost(reason?: string): void {
    if (disposed) return;
    socket?.close?.();
    if (reason === AUTH_REQUIRED) {
      auth.expire();
      return;
    }
    disconnected = true;
    status.textContent = `Terminal disconnected: ${reason ?? 'Connection lost'} `;
    const retry = document.createElement('button');
    retry.type = 'button';
    retry.textContent = 'Reconnect';
    retry.addEventListener('click', begin);
    status.append(retry);
    status.hidden = false;
  }

  function begin(): void {
    if (disposed || auth.token === undefined) return;
    controller?.dispose();
    socket?.close?.();
    disconnected = false;
    status.textContent = 'Connecting terminal…';
    status.hidden = false;
    const connection = connect(base, mode, browserEnvironment(), { token: auth.token, sessionId, blockId });
    socket = connection;
    controller = createSessionController({
      socket: connection,
      windowTarget: { addEventListener: () => undefined, removeEventListener: () => undefined },
      beforeUnloadHandler: () => undefined,
      createTerminal: () => {
        term = terminal(connection, notifier, container);
        if (active && term !== undefined) {
          term.activate();
          window.wetty_term = term;
        }
        return term;
      },
      createFileDownloader: () => new FileDownloader(),
      createFlowControl: () => new FlowControlClient(),
      enableMobileKeyboard: () => {
        mobileKeyboard(container);
      },
      showConnected: () => {
        status.hidden = true;
      },
      showDisconnected: lost,
      setTerminalReference: () => undefined,
      clearTerminalReference: (reference) => {
        if (window.wetty_term === reference) window.wetty_term = undefined;
        term = undefined;
      },
    });
    connection.on('disconnect', lost);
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
    reconnect(): void {
      if (disconnected) begin();
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      observer.disconnect();
      controller?.dispose();
      socket?.close?.();
      status.remove();
    },
  };
}

/** Opens a PTY or SSH terminal; `token` is the visit's, when WeTTY signs visitors in. */
function openTerminal(token?: string): void {
  if (terminalElement !== null) terminalElement.hidden = false;
  document.body.setAttribute('data-authenticated', 'true');
  const socket = connect(base, mode, browserEnvironment(), { token });
  const controller = createSessionController({
    socket,
    windowTarget: window,
    beforeUnloadHandler,
    createTerminal: () => terminal(socket, notifier),
    createFileDownloader: () => new FileDownloader(),
    createFlowControl: () => new FlowControlClient(),
    enableMobileKeyboard: () => {
      mobileKeyboard();
    },
    showConnected: () => {
      if (overlay !== null) overlay.style.display = 'none';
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
  // Failed handshakes precede creation of a browser session; still handle auth.
  const failed = (reason?: string): void => {
    if (token !== undefined && reason === AUTH_REQUIRED) auth.expire();
    else disconnect(reason);
  };
  socket.on('disconnect', failed);
  disposeUI = () => {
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
  const header = document.createElement('header');
  header.className = 'visit-toolbar';
  const identity = document.createElement('span');
  identity.textContent = `${backend.username} · ${backend.backend === 'rex' ? 'Rex workspace' : 'Terminal'}`;
  const logout = document.createElement('button');
  logout.type = 'button';
  logout.textContent = 'Sign out';
  logout.addEventListener('click', () => {
    void auth.logout().catch(() => {
      const message = root.querySelector('[role="status"]');
      if (message !== null) {
        message.textContent = 'Signed out locally. Server revocation failed; this visit will expire.';
      }
    });
  });
  header.append(identity, logout);
  const host = document.createElement('div');
  host.className = 'visit-content';
  root.replaceChildren(header, host);
  document.body.setAttribute('data-authenticated', 'true');
  if (backend.backend === 'rex') {
    const workspace = mountWorkspace(host, auth, createPane);
    window.addEventListener('beforeunload', beforeUnloadHandler);
    disposeUI = () => {
      workspace.dispose();
      window.removeEventListener('beforeunload', beforeUnloadHandler);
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
