import { FitAddon } from '@xterm/addon-fit';
import { ImageAddon } from '@xterm/addon-image';
import { WebLinksAddon } from '@xterm/addon-web-links';
import { WebglAddon } from '@xterm/addon-webgl';
import { Terminal } from '@xterm/xterm';

import { terminal as termElement } from '../disconnect/elements';
import { Notifier } from '../notifications';
import { setTitle } from '../title';
import { configureTerm } from './configuration';
import { setOptions } from './configuration/settings';
import { createTerminalControls } from './controls';
import { loadOptions } from './load';
import type { Transport } from '../transport.js';
import type { Options } from './options';

const isMobile = /iPhone|iPad|iPod|Android|webOS|BlackBerry|Opera Mini|IEMobile/i.test(navigator.userAgent);
const isWindows = /Windows/i.test(navigator.userAgent);
const controls = createTerminalControls();
controls.install();

export class Term extends Terminal {
  socket: Transport;
  fitAddon: FitAddon;
  loadOptions: () => Options;
  private configurationDisposer?: () => void;
  private sessionDisposed = false;
  private active = false;
  private terminalTitle = '';

  constructor(socket: Transport, notifier: Notifier) {
    super({ allowProposedApi: true });
    this.socket = socket;
    this.fitAddon = new FitAddon();
    this.loadAddon(this.fitAddon);
    this.loadAddon(new WebLinksAddon());
    this.loadAddon(new ImageAddon());
    this.loadOptions = loadOptions;
    // Use xterm's DOM renderer on Windows to avoid mis-scaled TUI rendering.
    if (!isMobile && !isWindows) {
      try {
        this.loadAddon(new WebglAddon());
      } catch {
        // WebGL not available — DOM renderer will be used
      }
    }
    this.parser.registerOscHandler(9, (data) => notifier.osc9(data));
    this.parser.registerOscHandler(777, (data) => notifier.osc777(data));
    this.onTitleChange((title) => {
      this.terminalTitle = title;
      if (this.active) setTitle(title);
    });
    setOptions(this, loadOptions());
  }

  /** Only the focused pane owns the shared editor and page title. */
  activate(): void {
    if (this.active || this.sessionDisposed) return;
    this.active = true;
    this.setConfigurationDisposer(configureTerm(this));
    setTitle(this.terminalTitle);
  }

  deactivate(): void {
    if (!this.active) return;
    this.active = false;
    this.configurationDisposer?.();
    this.configurationDisposer = undefined;
    controls.reset();
  }

  override focus(): void {
    if (this.active && !this.sessionDisposed) super.focus();
  }

  resizeTerm(): void {
    if (this.element?.getClientRects().length === 0) return;
    this.refresh(0, this.rows - 1);
    if (this.shouldFitTerm) this.fitAddon.fit();
    this.socket.emit('resize', { cols: this.cols, rows: this.rows });
  }

  get shouldFitTerm(): boolean {
    return this.loadOptions().wettyFitTerminal;
  }

  setConfigurationDisposer(disposer: () => void): void {
    this.configurationDisposer = disposer;
  }

  override dispose(): void {
    if (this.sessionDisposed) return;
    this.sessionDisposed = true;
    const disposeConfiguration = this.configurationDisposer;
    this.configurationDisposer = undefined;
    try {
      disposeConfiguration?.();
    } finally {
      try {
        if (this.active) controls.reset();
      } finally {
        super.dispose();
      }
    }
  }
}

export function terminal(
  socket: Transport,
  notifier: Notifier,
  container: HTMLElement | null = termElement,
): Term | undefined {
  const term = new Term(socket, notifier);
  if (container === null) {
    term.dispose();
    return undefined;
  }
  try {
    container.replaceChildren();
    term.open(container);
    if (container === termElement) term.activate();
    Notifier.requestPermissionOnClick(container);
    return term;
  } catch (error) {
    term.dispose();
    throw error;
  }
}
