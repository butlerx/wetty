/**
 * How the browser reaches its terminal: a WebSocket, or, where a proxy blocks
 * those, an event stream with POSTs. In `auto` mode a WebSocket gets
 * {@link OPEN_TIMEOUT_MS} to open before the event stream takes over.
 *
 * Either way the session sees one {@link Transport}: it listens for
 * {@link ServerToClientEvents} and emits {@link ClientToServerEvents}.
 */
import {
  type ClientControl,
  type ClientToServerEvents,
  inputBytes,
  MAX_INPUT_BYTES,
  parseServerControl,
  SESSION_HEADER,
  type ServerControl,
  serverControlTypes,
  type ServerToClientEvents,
} from '../../protocol/messages.js';

export type TransportMode = 'auto' | 'websocket' | 'sse';

type ServerEvent = keyof ServerToClientEvents;
type ClientEvent = keyof ClientToServerEvents;

export interface Transport {
  on<E extends ServerEvent>(event: E, listener: ServerToClientEvents[E]): Transport;
  off<E extends ServerEvent>(event: E, listener: ServerToClientEvents[E]): Transport;
  emit<E extends ClientEvent>(event: E, ...args: Parameters<ClientToServerEvents[E]>): Transport;
}

/** What the transports need from the browser; tests pass fakes. */
export interface TransportEnvironment {
  location: Pick<Location, 'protocol' | 'host' | 'pathname' | 'search'>;
  WebSocket: { new (url: string): WebSocket; readonly OPEN: number };
  EventSource: new (url: string) => EventSource;
  fetch: (url: string, init: RequestInit) => Promise<Pick<Response, 'status'>>;
  setTimeout: (callback: () => void, ms: number) => unknown;
  clearTimeout: (handle: unknown) => void;
}

/** How long `auto` waits for a WebSocket before falling back. */
export const OPEN_TIMEOUT_MS = 3000;
/** How long an event-stream POST waits after the session says it's busy. */
export const BUSY_RETRY_MS = 100;

/** What the browser sends, ready for the wire. */
type Outgoing = { kind: 'input'; bytes: Uint8Array<ArrayBuffer> } | { kind: 'control'; control: ClientControl };

/** What a channel reports back. */
interface ChannelHandlers {
  open(): void;
  data(data: string): void;
  control(control: ServerControl): void;
  /** `opened` says whether `open` was ever called. */
  close(reason: string, opened: boolean): void;
}

/** One connection to the terminal. */
interface Channel {
  send(message: Outgoing): void;
  /** Closes without reporting back. */
  close(): void;
}

/** The terminal's base URL path, from the page's: `/wetty/ssh/bob` is `/wetty`. */
export function basePath(pathname: string): string {
  const trim = (path: string): string => path.replace(/\/*$/, '');
  return trim(trim(pathname).replace(/ssh\/[^/]+$/, ''));
}

/**
 * `?page=` naming the page the terminal is on, path and query. The server
 * reads the user from `/ssh/<user>` and the session's URL options from it;
 * browsers don't reliably send a `Referer` on a WebSocket handshake.
 */
export function pageQuery(location: Pick<Location, 'pathname' | 'search'>): string {
  return `?page=${encodeURIComponent(location.pathname + location.search)}`;
}

/** The page's `data-transport`, or `auto`. */
export function transportMode(value: string | undefined): TransportMode {
  return value === 'websocket' || value === 'sse' ? value : 'auto';
}

class Emitter implements Transport {
  readonly #listeners = new Map<ServerEvent, Set<(...args: never[]) => void>>();
  #channel: Channel | undefined;

  on<E extends ServerEvent>(event: E, listener: ServerToClientEvents[E]): Transport {
    const listeners = this.#listeners.get(event) ?? new Set();
    listeners.add(listener);
    this.#listeners.set(event, listeners);
    return this;
  }

  off<E extends ServerEvent>(event: E, listener: ServerToClientEvents[E]): Transport {
    this.#listeners.get(event)?.delete(listener);
    return this;
  }

  emit<E extends ClientEvent>(event: E, ...args: Parameters<ClientToServerEvents[E]>): Transport {
    const message = outgoing(event, args);
    if (message !== undefined) this.#channel?.send(message);
    return this;
  }

  use(channel: Channel): void {
    this.#channel = channel;
  }

  dispatch<E extends ServerEvent>(event: E, ...args: Parameters<ServerToClientEvents[E]>): void {
    for (const listener of [...(this.#listeners.get(event) ?? [])]) {
      (listener as (...values: unknown[]) => void)(...args);
    }
  }
}

function outgoing<E extends ClientEvent>(event: E, args: Parameters<ClientToServerEvents[E]>): Outgoing | undefined {
  const [first, second] = args as unknown[];
  switch (event) {
    case 'input': {
      if (typeof first !== 'string' || first === '') return undefined;
      return { kind: 'input', bytes: inputBytes(first, second === true) };
    }
    case 'resize': {
      const { cols, rows } = first as { cols: number; rows: number };
      return { kind: 'control', control: { type: 'resize', cols, rows } };
    }
    case 'commit':
      return { kind: 'control', control: { type: 'commit', size: first as number } };
    default:
      return undefined;
  }
}

function openWebSocket(url: string, env: TransportEnvironment, handlers: ChannelHandlers): Channel {
  let opened = false;
  let closed = false;
  const socket = new env.WebSocket(url);
  socket.binaryType = 'arraybuffer';
  const decoder = new TextDecoder();
  socket.addEventListener('open', () => {
    if (closed) return;
    opened = true;
    handlers.open();
  });
  socket.addEventListener('message', (event: MessageEvent<unknown>) => {
    if (closed) return;
    if (typeof event.data === 'string') {
      const control = parseServerControl(event.data);
      if (control !== undefined) handlers.control(control);
    } else if (event.data instanceof ArrayBuffer) {
      handlers.data(decoder.decode(new Uint8Array(event.data), { stream: true }));
    }
  });
  socket.addEventListener('close', (event: CloseEvent) => {
    if (closed) return;
    closed = true;
    handlers.close(event.reason || 'Connection closed', opened);
  });
  return {
    send(message) {
      if (closed || socket.readyState !== env.WebSocket.OPEN) return;
      socket.send(message.kind === 'input' ? message.bytes : JSON.stringify(message.control));
    },
    close() {
      closed = true;
      socket.close();
    },
  };
}

function openEventStream(base: string, env: TransportEnvironment, handlers: ChannelHandlers): Channel {
  const source = new env.EventSource(`${base}/events${pageQuery(env.location)}`);
  const queue: Outgoing[] = [];
  let token: string | undefined;
  let posting = false;
  let closed = false;

  function fail(reason: string): void {
    if (closed) return;
    closed = true;
    source.close();
    handlers.close(reason, token !== undefined);
  }

  source.addEventListener('session', (event: MessageEvent<string>) => {
    if (closed || token !== undefined) return;
    token = event.data;
    handlers.open();
    void pump();
  });
  source.addEventListener('data', (event: MessageEvent<string>) => {
    if (closed) return;
    try {
      const data: unknown = JSON.parse(event.data);
      if (typeof data === 'string') handlers.data(data);
    } catch {
      // Not output: ignore it.
    }
  });
  serverControlTypes.forEach((type) => {
    source.addEventListener(type, () => {
      if (!closed) handlers.control({ type });
    });
  });
  // EventSource reconnects on its own, into a new session; stop instead.
  source.addEventListener('error', () => {
    fail(token === undefined ? 'Cannot reach the terminal' : 'Connection lost');
  });

  /** The next message to POST: input typed meanwhile goes as one. */
  function take(): Outgoing | undefined {
    const next = queue.shift();
    if (next?.kind !== 'input') return next;
    const parts = [next.bytes];
    let { length } = next.bytes;
    while (queue.length > 0) {
      const [following] = queue;
      if (following.kind !== 'input' || length + following.bytes.length > MAX_INPUT_BYTES) break;
      parts.push(following.bytes);
      length += following.bytes.length;
      queue.shift();
    }
    const bytes = new Uint8Array(length);
    let offset = 0;
    for (const part of parts) {
      bytes.set(part, offset);
      offset += part.length;
    }
    return { kind: 'input', bytes };
  }

  /** POSTs queued messages one at a time, in order. */
  async function pump(): Promise<void> {
    if (posting || closed || token === undefined) return;
    const message = take();
    if (message === undefined) return;
    posting = true;
    try {
      const response = await env.fetch(message.kind === 'input' ? `${base}/input` : `${base}/control`, {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          [SESSION_HEADER]: token,
          'Content-Type': message.kind === 'input' ? 'application/octet-stream' : 'application/json',
        },
        body: message.kind === 'input' ? message.bytes : JSON.stringify(message.control),
      });
      if (response.status === 404) {
        fail('Session ended');
        return;
      }
      if (response.status === 503) {
        queue.unshift(message);
        await new Promise<void>((resolve) => {
          env.setTimeout(resolve, BUSY_RETRY_MS);
        });
      }
    } catch {
      fail('Connection lost');
      return;
    } finally {
      posting = false;
    }
    void pump();
  }

  return {
    send(message) {
      if (closed) return;
      queue.push(message);
      void pump();
    },
    close() {
      closed = true;
      source.close();
    },
  };
}

/** Connects to the terminal under `base`. */
export function connect(base: string, mode: TransportMode, env: TransportEnvironment): Transport {
  const transport = new Emitter();
  const handlers = (fallBack?: () => void): ChannelHandlers => ({
    open: () => {
      transport.dispatch('connect');
    },
    data: (data) => {
      transport.dispatch('data', data);
    },
    control: (control) => {
      transport.dispatch(control.type);
    },
    close: (reason, opened) => {
      if (!opened && fallBack !== undefined) fallBack();
      else transport.dispatch('disconnect', reason);
    },
  });
  const eventStream = (): void => {
    transport.use(openEventStream(base, env, handlers()));
  };
  const scheme = env.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${scheme}//${env.location.host}${base}/ws${pageQuery(env.location)}`;

  if (mode === 'sse') {
    eventStream();
    return transport;
  }
  if (mode === 'websocket') {
    transport.use(openWebSocket(url, env, handlers()));
    return transport;
  }

  let socket: Channel | undefined;
  let fellBack = false;
  let timer: unknown;
  const fallBack = (): void => {
    if (fellBack) return;
    fellBack = true;
    env.clearTimeout(timer);
    socket?.close();
    eventStream();
  };
  timer = env.setTimeout(fallBack, OPEN_TIMEOUT_MS);
  try {
    socket = openWebSocket(url, env, {
      ...handlers(fallBack),
      open: () => {
        env.clearTimeout(timer);
        transport.dispatch('connect');
      },
    });
    transport.use(socket);
  } catch {
    fallBack();
  }
  return transport;
}

/** The browser's own environment. */
export function browserEnvironment(): TransportEnvironment {
  return {
    location: window.location,
    WebSocket: window.WebSocket,
    EventSource: window.EventSource,
    fetch: (url, init) => window.fetch(url, init),
    setTimeout: (callback, ms) => window.setTimeout(callback, ms),
    clearTimeout: (handle) => {
      window.clearTimeout(handle as number);
    },
  };
}
