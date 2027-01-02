/* eslint-disable max-classes-per-file -- fakes for the browser's WebSocket and event stream */
import { expect } from 'chai';
import 'mocha';

import {
  AUTH_REQUIRED,
  REQUEST_REFUSED,
  UNREACHABLE,
  BUSY_RETRY_MS,
  connect,
  EventStreamParser,
  isDropped,
  OPEN_TIMEOUT_MS,
  type Transport,
  type TransportEnvironment,
  transportMode,
} from './transport';

type Handler = (event: unknown) => void;

class FakeTarget {
  readonly handlers = new Map<string, Handler[]>();

  addEventListener(type: string, handler: Handler): void {
    this.handlers.set(type, [...(this.handlers.get(type) ?? []), handler]);
  }

  fire(type: string, event: unknown = {}): void {
    for (const handler of this.handlers.get(type) ?? []) handler(event);
  }
}

class FakeWebSocket extends FakeTarget {
  static readonly OPEN = 1;
  static readonly opened: FakeWebSocket[] = [];
  readyState = 0;
  binaryType = 'blob';
  closed = false;
  readonly sent: unknown[] = [];

  constructor(
    readonly url: string,
    readonly protocols?: string[],
  ) {
    super();
    FakeWebSocket.opened.push(this);
  }

  send(data: unknown): void {
    this.sent.push(data);
  }

  close(): void {
    this.closed = true;
  }

  open(): void {
    this.readyState = 1;
    this.fire('open');
  }
}

/** Runs everything already queued, promises included. */
const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });

const EVENT_STREAM = new Headers({ 'Content-Type': 'text/event-stream; charset=utf-8' });

/** The server's side of one `GET /events`. */
class FakeEventStream {
  static readonly opened: FakeEventStream[] = [];
  readonly body: ReadableStream<Uint8Array<ArrayBuffer>>;
  #stream!: ReadableStreamDefaultController<Uint8Array<ArrayBuffer>>;

  constructor(
    readonly url: string,
    readonly init: RequestInit,
  ) {
    this.body = new ReadableStream({
      start: (controller) => {
        this.#stream = controller;
      },
    });
    FakeEventStream.opened.push(this);
  }

  get closed(): boolean {
    return this.init.signal?.aborted === true;
  }

  async event(type: string, data = ''): Promise<void> {
    this.#stream.enqueue(new TextEncoder().encode(`event: ${type}\ndata: ${data}\n\n`));
    await flush();
  }

  async end(): Promise<void> {
    this.#stream.close();
    await flush();
  }
}

interface Post {
  url: string;
  init: RequestInit;
  respond(status: number): Promise<void>;
}

function environment(protocol = 'http:') {
  FakeWebSocket.opened.length = 0;
  FakeEventStream.opened.length = 0;
  const timers: { callback: () => void; ms: number; cleared: boolean }[] = [];
  const posts: Post[] = [];
  const env: TransportEnvironment = {
    location: { protocol, host: 'wetty.example', pathname: '/wetty/ssh/bob', search: '?command=top' },
    WebSocket: FakeWebSocket as unknown as TransportEnvironment['WebSocket'],
    fetch: (url, init) =>
      new Promise((resolve) => {
        if (url.includes('/events')) {
          resolve({ status: 200, headers: EVENT_STREAM, body: new FakeEventStream(url, init).body });
          return;
        }
        posts.push({
          url,
          init,
          respond: async (status) => {
            resolve({ status });
            await flush();
          },
        });
      }),
    setTimeout: (callback, ms) => {
      const timer = { callback, ms, cleared: false };
      timers.push(timer);
      return timer;
    },
    clearTimeout: (handle) => {
      (handle as { cleared: boolean }).cleared = true;
    },
  };
  const fireTimers = async (ms: number): Promise<void> => {
    for (const timer of timers.filter((t) => t.ms === ms && !t.cleared)) {
      timer.cleared = true;
      timer.callback();
    }
    await flush();
  };
  return { env, posts, timers, fireTimers };
}

function record(transport: Transport) {
  const seen: unknown[][] = [];
  transport.on('connect', () => seen.push(['connect']));
  transport.on('data', (data) => seen.push(['data', data]));
  transport.on('login', () => seen.push(['login']));
  transport.on('logout', (reason) => seen.push(['logout', reason]));
  transport.on('disconnect', (reason) => seen.push(['disconnect', reason]));
  return seen;
}

const socket = (): FakeWebSocket => FakeWebSocket.opened[FakeWebSocket.opened.length - 1];
const source = (): FakeEventStream => FakeEventStream.opened[FakeEventStream.opened.length - 1];
function text(body: BodyInit | null | undefined): string {
  if (body instanceof Uint8Array) return new TextDecoder().decode(body);
  return typeof body === 'string' ? body : '';
}

describe('terminal transport', () => {
  it('finds the mode from the page', () => {
    expect(transportMode('sse')).to.equal('sse');
    expect(transportMode('websocket')).to.equal('websocket');
    expect(transportMode(undefined)).to.equal('auto');
    expect(transportMode('carrier-pigeon')).to.equal('auto');
  });

  describe('over a WebSocket', () => {
    it('connects under the base path, matching the page scheme', () => {
      const { env } = environment('https:');
      connect('/wetty', 'websocket', env);
      expect(socket().url).to.equal('wss://wetty.example/wetty/ws?page=%2Fwetty%2Fssh%2Fbob%3Fcommand%3Dtop');
      expect(socket().binaryType).to.equal('arraybuffer');
    });

    it('sends input as bytes and control as JSON', () => {
      const { env } = environment();
      const transport = connect('', 'websocket', env);
      transport.emit('input', 'early');
      socket().open();
      transport.emit('input', 'ls\r');
      transport.emit('input', '\xff', true);
      transport.emit('resize', { cols: 80, rows: 24 });
      transport.emit('commit', 4096);

      const [input, binary, resize, commit] = socket().sent;
      expect(socket().sent).to.have.length(4);
      expect([...(input as Uint8Array)]).to.deep.equal([...new TextEncoder().encode('ls\r')]);
      expect([...(binary as Uint8Array)]).to.deep.equal([0xff]);
      expect(resize).to.equal('{"type":"resize","cols":80,"rows":24}');
      expect(commit).to.equal('{"type":"commit","size":4096}');
    });

    it('decodes output, even when a character spans frames', () => {
      const { env } = environment();
      const seen = record(connect('', 'websocket', env));
      socket().open();
      const bytes = new TextEncoder().encode('é!');
      socket().fire('message', { data: bytes.slice(0, 1).buffer });
      socket().fire('message', { data: bytes.slice(1).buffer });
      socket().fire('message', { data: '{"type":"login"}' });
      socket().fire('message', { data: '{"type":"exec"}' });
      socket().fire('close', { reason: 'session over' });
      expect(seen).to.deep.equal([
        ['connect'],
        ['data', ''],
        ['data', 'é!'],
        ['login'],
        ['disconnect', 'session over'],
      ]);
    });
  });

  describe('over an event stream', () => {
    it('streams output and control events', async () => {
      const { env } = environment();
      const seen = record(connect('/wetty', 'sse', env));
      expect(source().url).to.equal('/wetty/events?page=%2Fwetty%2Fssh%2Fbob%3Fcommand%3Dtop');
      const headers = new Headers(source().init.headers);
      expect(headers.get('X-WeTTY-Client')).to.equal('1');
      expect(headers.has('Authorization')).to.equal(false);
      await source().event('session', 'token');
      await source().event('data', '"hello\\r\\n"');
      await source().event('data', 'not json');
      await source().event('login', '{"type":"login"}');
      await source().event('logout', '{"type":"logout","reason":"ssh: refused"}');
      await source().end();
      expect(seen).to.deep.equal([
        ['connect'],
        ['data', 'hello\r\n'],
        ['login'],
        ['logout', 'ssh: refused'],
        ['disconnect', 'Connection lost'],
      ]);
      expect(source().closed).to.equal(true);
    });

    it('posts one message at a time, batching input typed meanwhile', async () => {
      const { env, posts } = environment();
      const transport = connect('/wetty', 'sse', env);
      transport.emit('input', 'a');
      expect(posts).to.have.length(0);
      await source().event('session', 'token');
      await flush();
      transport.emit('input', 'b');
      transport.emit('input', 'c');
      transport.emit('resize', { cols: 100, rows: 30 });
      expect(posts).to.have.length(1);

      const [first] = posts;
      expect(first.url).to.equal('/wetty/input');
      expect(first.init.headers).to.deep.include({ 'X-WeTTY-Session': 'token' });
      expect(text(first.init.body)).to.equal('a');
      await first.respond(204);

      expect(posts).to.have.length(2);
      expect(text(posts[1]?.init.body)).to.equal('bc');
      await posts[1]?.respond(204);
      expect(posts[2]?.url).to.equal('/wetty/control');
      expect(posts[2]?.init.body).to.equal('{"type":"resize","cols":100,"rows":30}');
    });

    it('retries when the session is busy and stops when it is gone', async () => {
      const { env, posts, fireTimers } = environment();
      const transport = connect('', 'sse', env);
      const seen = record(transport);
      await source().event('session', 'token');
      transport.emit('input', 'x');
      await flush();
      await posts[0]?.respond(503);
      expect(posts).to.have.length(1);
      await fireTimers(BUSY_RETRY_MS);
      expect(posts).to.have.length(2);
      expect(text(posts[1]?.init.body)).to.equal('x');
      await posts[1]?.respond(404);
      expect(seen).to.deep.equal([['connect'], ['disconnect', 'Session ended']]);
      expect(source().closed).to.equal(true);
    });

    it('refuses an answer that is not an event stream', async () => {
      for (const headers of [new Headers({ 'Content-Type': 'text/html' }), new Headers()]) {
        const { env } = environment();
        // Left open, as a page that never finishes would be.
        const body = new ReadableStream<Uint8Array<ArrayBuffer>>({
          start(controller) {
            controller.enqueue(new TextEncoder().encode('event: session\ndata: token\n\n'));
          },
        });
        let signal: AbortSignal | null | undefined;
        env.fetch = (_url, init) => {
          ({ signal } = init);
          return Promise.resolve({ status: 200, headers, body });
        };
        const seen = record(connect('/wetty', 'sse', env));
        // eslint-disable-next-line no-await-in-loop -- independent answers
        await flush();
        expect(seen).to.deep.equal([['disconnect', UNREACHABLE]]);
        expect(signal?.aborted).to.equal(true);
      }
    });
  });

  describe('authorized connections', () => {
    it('sends the credential only as a fixed WebSocket subprotocol and encodes selectors', () => {
      const { env } = environment();
      const transport = connect('/wetty', 'websocket', env, { token: 'abc', sessionId: 's /?', blockId: 'b&1' });
      expect(socket().protocols).to.deep.equal(['wetty', 'wetty-auth.abc']);
      expect(socket().url).not.to.contain('abc');
      const url = new URL(socket().url);
      expect(url.searchParams.get('session_id')).to.equal('s /?');
      expect(url.searchParams.get('block_id')).to.equal('b&1');
      transport.close?.();
      expect(socket().closed).to.equal(true);
    });

    it('does not fall back or retry a rejected authorization close', async () => {
      const { env, fireTimers, posts } = environment();
      const seen = record(connect('', 'auto', env, { token: 'credential' }));
      socket().fire('close', { code: 4001, reason: '' });
      await fireTimers(OPEN_TIMEOUT_MS);
      expect(seen).to.deep.equal([['disconnect', AUTH_REQUIRED]]);
      expect(posts).to.have.length(0);
      expect(FakeEventStream.opened).to.have.length(0);
    });

    it('treats a heartbeat policy closure as connection loss, not revoked authentication', () => {
      const { env } = environment();
      const seen = record(connect('', 'websocket', env, { token: 'a'.repeat(64) }));
      socket().open();
      socket().fire('close', { code: 1008, reason: 'no pong within the ping timeout' });
      expect(seen).to.deep.equal([['connect'], ['disconnect', 'no pong within the ping timeout']]);
    });

    it('aborts a disposed auto transport before fallback', async () => {
      const { env, fireTimers, posts } = environment();
      const transport = connect('', 'auto', env, { token: 'credential' });
      transport.close?.();
      await fireTimers(OPEN_TIMEOUT_MS);
      expect(posts).to.have.length(0);
      expect(socket().closed).to.equal(true);
    });

    it('streams incremental UTF-8 SSE and authorizes both POST routes without mixing session tokens', async () => {
      const { env } = environment();
      const requests: { url: string; init: RequestInit }[] = [];
      let stream!: ReadableStreamDefaultController<Uint8Array<ArrayBuffer>>;
      const body = new ReadableStream<Uint8Array<ArrayBuffer>>({
        start(controller) {
          stream = controller;
        },
      });
      env.fetch = (url, init) => {
        requests.push({ url, init });
        return Promise.resolve(
          url.includes('/events') ? { status: 200, headers: EVENT_STREAM, body } : { status: 204 },
        );
      };
      const transport = connect('/wetty', 'sse', env, { token: 'visit-secret', sessionId: 's1', blockId: 'b1' });
      const seen = record(transport);
      await flush();
      const bytes = new TextEncoder().encode(
        ': comment\r\nevent: session\r\ndata: routing-token\r\n\r\nevent: data\r\ndata: "é!"\r\n\r\n',
      );
      // Byte-by-byte includes split UTF-8, field names and CRLF pairs.
      for (const byte of bytes) stream.enqueue(new Uint8Array([byte]));
      await flush();
      transport.emit('input', 'hello');
      transport.emit('resize', { rows: 24, cols: 80 });
      await flush();
      expect(seen).to.deep.equal([['connect'], ['data', 'é!']]);
      expect(FakeEventStream.opened).to.have.length(0);
      expect(requests.map((request) => request.url.split('?')[0])).to.deep.equal([
        '/wetty/events',
        '/wetty/input',
        '/wetty/control',
      ]);
      for (const request of requests) {
        expect(new Headers(request.init.headers).get('Authorization')).to.equal('Bearer visit-secret');
        expect(request.init.cache).to.equal('no-store');
        expect(request.url).not.to.contain('visit-secret');
      }
      expect(new Headers(requests[1].init.headers).get('X-WeTTY-Session')).to.equal('routing-token');
      expect(new URL(requests[0].url, 'http://test').searchParams.get('block_id')).to.equal('b1');
      transport.close?.();
      expect(requests[0].init.signal?.aborted).to.equal(true);
      stream.close();
    });

    it('returns to login only on 401 from either an SSE stream or a POST, with no retries', async () => {
      for (const [failureRoute, status, reason] of [
        ['stream', 401, AUTH_REQUIRED],
        ['post', 401, AUTH_REQUIRED],
        ['stream', 403, REQUEST_REFUSED],
        ['post', 403, REQUEST_REFUSED],
      ] as const) {
        const { env } = environment();
        let stream!: ReadableStreamDefaultController<Uint8Array<ArrayBuffer>>;
        const body = new ReadableStream<Uint8Array<ArrayBuffer>>({
          start(controller) {
            stream = controller;
          },
        });
        let count = 0;
        env.fetch = (url) => {
          count += 1;
          if (failureRoute === 'stream') return Promise.resolve({ status });
          return Promise.resolve(url.includes('/events') ? { status: 200, headers: EVENT_STREAM, body } : { status });
        };
        const transport = connect('', 'sse', env, { token: 'visit' });
        const seen = record(transport);
        // eslint-disable-next-line no-await-in-loop -- independent rejection scenarios
        await flush();
        if (failureRoute === 'post') {
          stream.enqueue(new TextEncoder().encode('event: session\ndata: route\n\n'));
          transport.emit('input', 'x');
          // eslint-disable-next-line no-await-in-loop -- let ordered input POST complete
          await flush();
        }
        expect(seen[seen.length - 1]).to.deep.equal(['disconnect', reason]);
        expect(count).to.equal(failureRoute === 'stream' ? 1 : 2);
        transport.close?.();
        stream.close();
      }
    });

    it('returns to login when a live SSE visit is revoked', async () => {
      const { env } = environment();
      const events = 'event: session\ndata: route\n\nevent: expired\ndata: Authentication expired\n\n';
      const { body } = new Response(events);
      env.fetch = () => Promise.resolve({ status: 200, headers: EVENT_STREAM, body });
      const seen = record(connect('', 'sse', env, { token: 'visit' }));
      await flush();
      await flush();
      expect(seen).to.deep.equal([['connect'], ['disconnect', AUTH_REQUIRED]]);
    });

    it('parses comments, multiline data, bare CR, empty data, and dispatches only on a blank line', () => {
      const seen: string[][] = [];
      const parser = new EventStreamParser((event, data) => {
        seen.push([event, data]);
      });
      parser.push(': ignored\revent: notice\rdata: one\r');
      parser.push('\ndata: two\r\n\r');
      parser.push('\ndata:\n\ndata: unfinished');
      expect(seen).to.deep.equal([
        ['notice', 'one\ntwo'],
        ['message', ''],
      ]);
    });

    it('parses the same events wherever the chunks split', () => {
      const stream = 'event: data\r\ndata: one\r\n\r\ndata: two\rdata: three\r\r: x\n\nevent: data\ndata: é\n\n';
      const parse = (chunks: string[]): string[][] => {
        const seen: string[][] = [];
        const parser = new EventStreamParser((event, data) => {
          seen.push([event, data]);
        });
        for (const chunk of chunks) parser.push(chunk);
        return seen;
      };
      const expected = [
        ['data', 'one'],
        ['message', 'two\nthree'],
        ['data', 'é'],
      ];
      expect(parse(Array.from(stream))).to.deep.equal(expected);
      for (let at = 0; at <= stream.length; at += 1) {
        expect(parse([stream.slice(0, at), '', stream.slice(at)]), `split at ${String(at)}`).to.deep.equal(expected);
      }
    });
  });

  describe('in auto mode', () => {
    it('stays on a WebSocket that opens', async () => {
      const { env, fireTimers } = environment();
      const seen = record(connect('', 'auto', env));
      socket().open();
      await fireTimers(OPEN_TIMEOUT_MS);
      expect(seen).to.deep.equal([['connect']]);
      expect(FakeEventStream.opened).to.have.length(0);
    });

    it('falls back when the WebSocket fails to open', async () => {
      const { env } = environment();
      const seen = record(connect('/wetty', 'auto', env));
      socket().fire('close', { reason: '' });
      expect(FakeEventStream.opened).to.have.length(1);
      await source().event('session', 'token');
      expect(seen).to.deep.equal([['connect']]);
    });

    it('falls back when the WebSocket takes too long', async () => {
      const { env, fireTimers } = environment();
      const seen = record(connect('', 'auto', env));
      await fireTimers(OPEN_TIMEOUT_MS);
      expect(socket().closed).to.equal(true);
      socket().open();
      expect(seen).to.deep.equal([]);
      await source().event('session', 'token');
      expect(seen).to.deep.equal([['connect']]);
    });

    it('reports a WebSocket that drops after opening, without falling back', () => {
      const { env } = environment();
      const seen = record(connect('', 'auto', env));
      socket().open();
      socket().fire('close', { reason: '' });
      expect(seen).to.deep.equal([['connect'], ['disconnect', 'Connection closed']]);
      expect(FakeEventStream.opened).to.have.length(0);
    });
  });

  it('tells a lost connection from one that ended for good', () => {
    for (const reason of [undefined, 'Connection lost', 'Connection closed', 'server shutting down']) {
      expect(isDropped(reason), reason).to.equal(true);
    }
    for (const reason of [
      AUTH_REQUIRED,
      REQUEST_REFUSED,
      'Session ended',
      'session over',
      'Cannot reach the terminal',
    ]) {
      expect(isDropped(reason), reason).to.equal(false);
    }
  });
});
