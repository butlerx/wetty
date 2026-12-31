import '../assets/scss/styles.scss';

import { disconnected, plainTerminal, resetPage, visitor } from './state/page';
import { mountControls } from './ui/Controls';
import { mountDisconnected } from './ui/Disconnected';
import { mountWorkspace } from './ui/Workspace';
import { mountAuth, VisitAuth } from './wetty/auth';
import { disconnect } from './wetty/disconnect';
import { verifyPrompt } from './wetty/disconnect/verify';
import { FileDownloader } from './wetty/download';
import { responseError } from './wetty/errors';
import { FlowControlClient } from './wetty/flowcontrol';
import { mobileKeyboard } from './wetty/mobile';
import { Notifier } from './wetty/notifications';
import { backgroundOf, paneFactory } from './wetty/pane';
import './wetty/serviceWorker';
import { terminal, type Term } from './wetty/term/index';
import { createSessionController } from './wetty/term/session';
import { resetTitle } from './wetty/title';
import { installTooltips } from './wetty/tooltip';
import { AUTH_REQUIRED, browserEnvironment, connect, transportMode } from './wetty/transport';

installTooltips();

const root = document.getElementById('app');
/** The page's sidebar: settings, on-screen keys and sign out, and a Rex workspace's sessions. */
const sidebar = document.getElementById('sidebar');
if (sidebar !== null) mountControls(sidebar);
if (root?.parentElement != null) {
  mountDisconnected(root.parentElement, () => {
    window.location.reload();
  });
}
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
  resetPage();
  resetTitle();
}

/** Opens a PTY or SSH terminal in `host`; `token` is the visit's, when WeTTY signs visitors in. */
function openTerminal(host: HTMLElement, token?: string): void {
  const container = document.createElement('div');
  container.id = 'terminal';
  host.append(container);
  plainTerminal.value = true;
  document.body.setAttribute('data-authenticated', 'true');
  const socket = connect(base, mode, browserEnvironment(), { token });
  let opened: Term | undefined;
  const page = root?.parentElement;
  const onOptions = (): void => {
    // What surrounds the terminal has the terminal's own background.
    page?.style.setProperty('--pane', backgroundOf(opened) ?? null);
  };
  window.addEventListener('wetty:options', onOptions);
  const controller = createSessionController({
    socket,
    windowTarget: window,
    beforeUnloadHandler,
    createTerminal: () => {
      opened = terminal(socket, notifier, container);
      opened.activate();
      onOptions();
      return opened;
    },
    createFileDownloader: () => new FileDownloader(),
    createFlowControl: () => new FlowControlClient(),
    enableMobileKeyboard: () => {
      mobileKeyboard(container);
    },
    showConnected: () => {
      disconnected.value = undefined;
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
  // The sidebar beside it opens and closes too, not only the window.
  const observer = new ResizeObserver(() => {
    window.dispatchEvent(new Event('resize'));
  });
  observer.observe(container);
  disposeUI = () => {
    window.removeEventListener('wetty:options', onOptions);
    page?.style.removeProperty('--pane');
    observer.disconnect();
    controller.dispose();
    socket.close?.();
    container.remove();
  };
}

async function openVisit(): Promise<void> {
  const response = await auth.request('/backend');
  if (!response.ok) throw await responseError(response, 'Backend unavailable');
  const backend = (await response.json()) as { backend: string; username: string };
  if (root === null || auth.token === undefined || unloading) return;
  if (!['pty', 'ssh', 'rex'].includes(backend.backend)) throw new Error('Unsupported backend');
  clearUI();
  visitor.value = {
    name: backend.username,
    signOut: () => {
      void auth.logout().catch(() => {
        const message = root.querySelector('[role="status"]');
        if (message !== null) {
          message.textContent = "You are signed out here, but WeTTY couldn't be told. The visit ends by itself.";
        }
      });
    },
  };
  const host = document.createElement('div');
  host.className = 'visit-content';
  root.replaceChildren(host);
  document.body.setAttribute('data-authenticated', 'true');
  if (backend.backend === 'rex') {
    if (sidebar === null) throw new Error('Sidebar missing');
    // Leaving needs no warning: Rex keeps everything running.
    const workspace = mountWorkspace(host, auth, paneFactory({ base, mode, auth, notifier }), {
      account: backend.username,
      sidebar,
    });
    disposeUI = () => {
      workspace.dispose();
    };
    return;
  }
  openTerminal(host, auth.token);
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
} else if (root !== null) {
  openTerminal(root);
}
