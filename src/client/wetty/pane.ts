import { signal } from '@preact/signals';

import { FileDownloader } from './download';
import { FlowControlClient } from './flowcontrol';
import { mobileKeyboard } from './mobile';
import { terminal, type Term } from './term/index';
import { loadOptions } from './term/load';
import { createSessionController } from './term/session';
import { AUTH_REQUIRED, browserEnvironment, connect, type TransportMode } from './transport';
import type { VisitAuth } from './auth';
import type { Notifier } from './notifications';
import type { PaneFactory } from './workspace/registry';

export interface PaneDependencies {
  base: string;
  mode: TransportMode;
  auth: VisitAuth;
  notifier: Notifier;
}

/** What surrounds a terminal has the terminal's own background. */
export const backgroundOf = (term: Term | undefined): string | undefined =>
  (term?.options.theme?.background ?? '').trim() || undefined;

/** Makes the terminals of a Rex workspace, each with a connection of its own. */
export function paneFactory({ base, mode, auth, notifier }: PaneDependencies): PaneFactory {
  return (container, sessionId, blockId) => {
    const problem = signal<string | undefined>(undefined);
    const background = signal<string | undefined>(undefined);
    let term: Term | undefined;
    let socket: ReturnType<typeof connect> | undefined;
    let controller: ReturnType<typeof createSessionController> | undefined;
    let active = false;
    let disposed = false;
    let wantsFocus = false;
    const observer = new ResizeObserver(() => {
      term?.resizeTerm();
    });
    observer.observe(container);

    // Another pane's settings are this one's too.
    function onOptions(): void {
      if (term === undefined) return;
      if (!active) {
        const { cols: _cols, rows: _rows, ...options } = loadOptions().xterm;
        term.options = options;
        term.resizeTerm();
      }
      background.value = backgroundOf(term);
    }
    window.addEventListener('wetty:options', onOptions);

    function lost(reason?: string): void {
      if (disposed) return;
      socket?.close?.();
      if (reason === AUTH_REQUIRED) {
        auth.expire();
        return;
      }
      problem.value = reason ?? 'The connection was lost. What runs in this pane keeps running.';
    }

    function begin(): void {
      if (disposed || auth.token === undefined) return;
      controller?.dispose();
      socket?.close?.();
      problem.value = undefined;
      const connection = connect(base, mode, browserEnvironment(), { token: auth.token, sessionId, blockId });
      socket = connection;
      controller = createSessionController({
        socket: connection,
        windowTarget: { addEventListener: () => undefined, removeEventListener: () => undefined },
        beforeUnloadHandler: () => undefined,
        createTerminal: () => {
          term = terminal(connection, notifier, container);
          background.value = backgroundOf(term);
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
          problem.value = undefined;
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
      problem,
      background,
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
        if (problem.value !== undefined) begin();
      },
      dispose(): void {
        if (disposed) return;
        disposed = true;
        observer.disconnect();
        controller?.dispose();
        socket?.close?.();
        window.removeEventListener('wetty:options', onOptions);
      },
    };
  };
}
