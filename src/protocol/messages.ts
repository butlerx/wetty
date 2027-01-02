/**
 * The terminal wire protocol, shared by both transports.
 *
 * - WebSocket (`{base}/ws`): binary frames carry terminal bytes both ways;
 *   text frames carry JSON control messages.
 * - Event stream (`{base}/events`) with POSTs to `{base}/input` (bytes) and
 *   `{base}/control` (JSON), for proxies that block WebSockets. Output comes
 *   as `data` events holding a JSON string; control as `login`/`logout`
 *   events holding their JSON. An `expired` event comes last when the visit is
 *   no longer signed in, as close code 4001 does on a WebSocket.
 *
 * `fixtures/messages.json` holds representative messages; the Rust server's
 * tests read the same file.
 */

/** Terminal dimensions sent by the browser when xterm is resized. */
export interface TerminalDimensions {
  cols: number;
  rows: number;
}

/** A control message the browser sends. */
export type ClientControl = { type: 'resize'; cols: number; rows: number } | { type: 'commit'; size: number };

/** A control message the server sends. */
export type ServerControl = { type: 'login' } | { type: 'logout'; reason?: string };

/** The names the server's control messages go by, as event-stream events too. */
export const serverControlTypes = ['login', 'logout'] as const satisfies ServerControl['type'][];

/** The header naming an event-stream session in its POSTs. */
export const SESSION_HEADER = 'X-WeTTY-Session';

/**
 * The header saying a request comes from WeTTY's own page: browsers leave both
 * `Origin` and `Sec-Fetch-Site` out of a GET over plain HTTP. Another site can't
 * send it without a CORS preflight, which the server never grants.
 */
export const CLIENT_HEADER = 'X-WeTTY-Client';

/** The most terminal input the server takes in one message. */
export const MAX_INPUT_BYTES = 1_000_000;

/** What the browser sends a session. */
export interface ClientToServerEvents {
  input(input: string, binary?: boolean): void;
  resize(dimensions: TerminalDimensions): void;
  commit(size: number): void;
}

/** What a session tells the browser, and how the connection fares. */
export interface ServerToClientEvents {
  connect(): void;
  data(data: string): void;
  login(): void;
  /** The session is over, for `reason` unless its program ended. */
  logout(reason?: string): void;
  disconnect(reason?: string): void;
}

/** Parses a server control message; `undefined` for anything else. */
export function parseServerControl(json: string): ServerControl | undefined {
  let message: unknown;
  try {
    message = JSON.parse(json);
  } catch {
    return undefined;
  }
  if (typeof message !== 'object' || message === null || !('type' in message)) return undefined;
  if (message.type === 'login') return { type: 'login' };
  if (message.type !== 'logout') return undefined;
  return 'reason' in message && typeof message.reason === 'string'
    ? { type: 'logout', reason: message.reason }
    : { type: 'logout' };
}

/**
 * Terminal input as bytes. xterm hands binary input (from `onBinary`) as a
 * string with one byte per character; everything else is UTF-8.
 */
export function inputBytes(input: string, binary = false): Uint8Array<ArrayBuffer> {
  if (!binary) return new TextEncoder().encode(input);
  return Uint8Array.from(input, (char) => char.charCodeAt(0) % 256);
}
