/* eslint-disable max-classes-per-file -- parser and transport are private wire-level state machines */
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
  /** Optional for legacy socket fakes; real transports always provide it. */
  close?(): void;
}

export interface ConnectionOptions {
  token?: string;
  sessionId?: string;
  blockId?: string;
}

export const AUTH_REQUIRED = 'Authentication required';
/** One request was refused, such as for its origin; the visit is still signed in. */
export const REQUEST_REFUSED = 'The server refused this request';
/** The server answered the request for an event stream with something else. */
const UNREACHABLE = 'Cannot reach the terminal';
/** The server has no such session any more. */
const SESSION_ENDED = 'Session ended';
/** What the server closes a WebSocket with after the program ended. */
const SESSION_OVER = 'session over';

const FINAL_REASONS: readonly string[] = [AUTH_REQUIRED, REQUEST_REFUSED, UNREACHABLE, SESSION_ENDED, SESSION_OVER];

/**
 * Whether a `disconnect` for this reason only lost the connection, so that a new
 * one may work. What the server itself ends arrives as a `logout` instead.
 */
export function isDropped(reason: string | undefined): boolean {
  return reason === undefined || !FINAL_REASONS.includes(reason);
}

/** What the transports need from the browser; tests pass fakes. */
export interface TransportEnvironment {
  location: Pick<Location, 'protocol' | 'host' | 'pathname' | 'search'>;
  WebSocket: { new (url: string, protocols?: string[]): WebSocket; readonly OPEN: number };
  EventSource: new (url: string) => EventSource;
  fetch: (url: string, init: RequestInit) => Promise<Pick<Response, 'status'> & Partial<Pick<Response, 'body'>>>;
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

/**
 * `?page=` naming the page the terminal is on, path and query. The server
 * reads the user from `/ssh/<user>` and the session's URL options from it;
 * browsers don't reliably send a `Referer` on a WebSocket handshake.
 */
export function pageQuery(location: Pick<Location, 'pathname' | 'search'>): string {
  return `?page=${encodeURIComponent(location.pathname + location.search)}`;
}

function connectionQuery(location: Pick<Location, 'pathname' | 'search'>, options: ConnectionOptions): string {
  let query = pageQuery(location);
  if (options.sessionId !== undefined) query += `&session_id=${encodeURIComponent(options.sessionId)}`;
  if (options.blockId !== undefined) query += `&block_id=${encodeURIComponent(options.blockId)}`;
  return query;
}

/** Incremental SSE lines; UTF-8 decoding is performed by the stream reader. */
export class EventStreamParser {
  #line = '';
  #skipLF = false;
  #event = '';
  #data: string[] = [];

  constructor(private readonly dispatch: (event: string, data: string) => void) {}

  push(chunk: string): void {
    for (const character of chunk) {
      if (this.#skipLF) {
        this.#skipLF = false;
        if (character === '\n') {
          // eslint-disable-next-line no-continue -- the LF belongs to the preceding CR
          continue;
        }
      }
      if (character === '\r' || character === '\n') {
        this.line(this.#line);
        this.#line = '';
        this.#skipLF = character === '\r';
      } else {
        this.#line += character;
      }
    }
  }

  private line(line: string): void {
    if (line === '') {
      if (this.#data.length > 0) this.dispatch(this.#event || 'message', this.#data.join('\n'));
      this.#data = [];
      this.#event = '';
      return;
    }
    if (line.startsWith(':')) return;
    const colon = line.indexOf(':');
    const field = colon < 0 ? line : line.slice(0, colon);
    const value = colon < 0 ? '' : line.slice(colon + 1).replace(/^ /, '');
    if (field === 'event') this.#event = value;
    if (field === 'data') this.#data.push(value);
  }
}

/** The page's `data-transport`, or `auto`. */
export function transportMode(value: string | undefined): TransportMode {
  return value === 'websocket' || value === 'sse' ? value : 'auto';
}

class Emitter implements Transport {
  readonly #listeners = new Map<ServerEvent, Set<(...args: never[]) => void>>();
  #channel: Channel | undefined;
  #closed = false;
  disposeTimer?: () => void;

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
    if (this.#closed) channel.close();
    else this.#channel = channel;
  }

  close(): void {
    if (this.#closed) return;
    this.#closed = true;
    this.disposeTimer?.();
    this.#channel?.close();
    this.#listeners.clear();
  }

  dispatch<E extends ServerEvent>(event: E, ...args: Parameters<ServerToClientEvents[E]>): void {
    if (this.#closed) return;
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

function openWebSocket(
  url: string,
  env: TransportEnvironment,
  handlers: ChannelHandlers,
  options: ConnectionOptions,
): Channel {
  let opened = false;
  let closed = false;
  const protocols = options.token === undefined ? undefined : ['wetty', `wetty-auth.${options.token}`];
  const socket = new env.WebSocket(url, protocols);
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
    const unauthorized = event.code === 4001 || event.code === 4401 || event.code === 4403;
    handlers.close(unauthorized ? AUTH_REQUIRED : event.reason || 'Connection closed', opened);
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

function openEventStream(
  base: string,
  env: TransportEnvironment,
  handlers: ChannelHandlers,
  options: ConnectionOptions,
): Channel {
  const abort = new AbortController();
  const source =
    options.token === undefined
      ? new env.EventSource(`${base}/events${connectionQuery(env.location, options)}`)
      : undefined;
  const queue: Outgoing[] = [];
  let token: string | undefined;
  let posting = false;
  let closed = false;
  const isClosed = (): boolean => closed;

  function fail(reason: string): void {
    if (closed) return;
    closed = true;
    source?.close();
    abort.abort();
    queue.length = 0;
    handlers.close(reason, token !== undefined);
  }

  function receive(type: string, text: string): void {
    if (closed) return;
    if (type === 'session' && token === undefined) {
      token = text;
      handlers.open();
      void pump();
    } else if (type === 'data') {
      try {
        const data: unknown = JSON.parse(text);
        if (typeof data === 'string') handlers.data(data);
      } catch {
        // Malformed output is not terminal data.
      }
    } else if (type === 'expired') {
      fail(AUTH_REQUIRED);
    } else if (serverControlTypes.includes(type as ServerControl['type'])) {
      const control = parseServerControl(text);
      if (control !== undefined) handlers.control(control);
    }
  }

  if (source !== undefined) {
    for (const type of ['session', 'data', 'expired', ...serverControlTypes]) {
      source.addEventListener(type, (event: MessageEvent<string>) => {
        receive(type, event.data);
      });
    }
    // Native EventSource reconnects into a new session; stop instead.
    source.addEventListener('error', () => {
      fail(token === undefined ? UNREACHABLE : 'Connection lost');
    });
  } else {
    void (async () => {
      try {
        const response = await env.fetch(`${base}/events${connectionQuery(env.location, options)}`, {
          headers: { Authorization: `Bearer ${options.token ?? ''}`, Accept: 'text/event-stream' },
          cache: 'no-store',
          credentials: 'same-origin',
          signal: abort.signal,
        });
        if (isClosed()) return;
        if (response.status === 401 || response.status === 403) {
          fail(response.status === 401 ? AUTH_REQUIRED : REQUEST_REFUSED);
          return;
        }
        if (response.status !== 200 || response.body == null) {
          fail(UNREACHABLE);
          return;
        }
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        const parser = new EventStreamParser(receive);
        try {
          while (!isClosed()) {
            // eslint-disable-next-line no-await-in-loop -- consume ordered stream chunks with backpressure
            const { value, done } = await reader.read();
            if (done) break;
            parser.push(decoder.decode(value, { stream: true }));
          }
          parser.push(decoder.decode());
        } finally {
          reader.releaseLock();
        }
        fail(token === undefined ? UNREACHABLE : 'Connection lost');
      } catch {
        if (!isClosed()) fail('Connection lost');
      }
    })();
  }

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
        cache: 'no-store',
        signal: abort.signal,
        headers: {
          ...(options.token === undefined ? {} : { Authorization: `Bearer ${options.token}` }),
          [SESSION_HEADER]: token,
          'Content-Type': message.kind === 'input' ? 'application/octet-stream' : 'application/json',
        },
        body: message.kind === 'input' ? message.bytes : JSON.stringify(message.control),
      });
      if (response.status === 401 || response.status === 403) {
        fail(response.status === 401 ? AUTH_REQUIRED : REQUEST_REFUSED);
        return;
      }
      if (response.status === 404) {
        fail(SESSION_ENDED);
        return;
      }
      if (response.status !== 503 && (response.status < 200 || response.status >= 300)) {
        fail('Connection lost');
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
      source?.close();
      abort.abort();
      queue.length = 0;
    },
  };
}

/** Connects to the terminal under `base`. */
export function connect(
  base: string,
  mode: TransportMode,
  env: TransportEnvironment,
  options: ConnectionOptions = {},
): Transport {
  const transport = new Emitter();
  const handlers = (fallBack?: () => void): ChannelHandlers => ({
    open: () => {
      transport.dispatch('connect');
    },
    data: (data) => {
      transport.dispatch('data', data);
    },
    control: (control) => {
      if (control.type === 'logout') transport.dispatch('logout', control.reason);
      else transport.dispatch('login');
    },
    close: (reason, opened) => {
      if (reason !== AUTH_REQUIRED && !opened && fallBack !== undefined) fallBack();
      else transport.dispatch('disconnect', reason);
    },
  });
  const eventStream = (): void => {
    transport.use(openEventStream(base, env, handlers(), options));
  };
  const scheme = env.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${scheme}//${env.location.host}${base}/ws${connectionQuery(env.location, options)}`;

  if (mode === 'sse') {
    eventStream();
    return transport;
  }
  if (mode === 'websocket') {
    transport.use(openWebSocket(url, env, handlers(), options));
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
  transport.disposeTimer = () => {
    env.clearTimeout(timer);
  };
  timer = env.setTimeout(fallBack, OPEN_TIMEOUT_MS);
  try {
    socket = openWebSocket(
      url,
      env,
      {
        ...handlers(fallBack),
        close: (reason, opened) => {
          env.clearTimeout(timer);
          handlers(fallBack).close(reason, opened);
        },
        open: () => {
          env.clearTimeout(timer);
          transport.dispatch('connect');
        },
      },
      options,
    );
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
