/* eslint-disable @typescript-eslint/no-non-null-assertion -- required elements in the fixed test fixture */
import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { mountSignIn } from '../ui/SignIn';
import { AuthenticationRequired, VisitAuth } from './auth';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });
const json = (data: unknown, status = 200): Response => new Response(JSON.stringify(data), { status });

describe('visit authentication', () => {
  let dom: JSDOM;
  let auth: VisitAuth;
  let forgotten: string[];
  let dispose: (() => void) | undefined;
  let calls: { path: string; init?: RequestInit }[];
  let backendStatus: number;
  let loginStatus: number;
  let root: HTMLElement;
  let expired: sinon.SinonSpy;

  beforeEach(() => {
    dom = new JSDOM('<main id="app"></main>', { url: 'https://wetty.test/wetty' });
    global.window = dom.window as unknown as Window & typeof globalThis;
    global.document = dom.window.document;
    root = document.getElementById('app')!;
    calls = [];
    backendStatus = 200;
    loginStatus = 200;
    expired = sinon.spy();
    const fetcher: typeof fetch = (input, init) => {
      if (typeof input !== 'string') throw new Error('Expected relative request path');
      const path = input;
      calls.push({ path, init });
      if (path.endsWith('/auth/login')) {
        return Promise.resolve(json({ token: 'memory-only', username: 'alice', expires_in: 3600 }, loginStatus));
      }
      if (path.endsWith('/auth/logout')) return Promise.resolve(new Response(null, { status: 204 }));
      return Promise.resolve(json({ backend: 'rex', username: 'alice' }, backendStatus));
    };
    forgotten = [];
    auth = new VisitAuth('/wetty', fetcher, expired, (url) => {
      forgotten.push(url);
      return Promise.resolve();
    });
  });

  afterEach(() => {
    dispose?.();
    dispose = undefined;
    auth.clear();
    sinon.restore();
    dom.window.close();
    Reflect.deleteProperty(globalThis, 'window');
    Reflect.deleteProperty(globalThis, 'document');
  });

  it('signs in through the proxy without credentials, and never persists the token', async () => {
    const storageGet = sinon.spy(dom.window.Storage.prototype, 'getItem');
    const storageSet = sinon.spy(dom.window.Storage.prototype, 'setItem');
    dom.window.document.cookie = 'old=unrelated';
    dispose = mountSignIn(root, auth, async () => {
      await auth.request('/backend');
    });
    expect(root.querySelector('input')).to.equal(null);
    await flush();
    expect(calls.map(({ path }) => path)).to.deep.equal(['/wetty/auth/login', '/wetty/backend']);
    expect(calls[0].init?.body).to.equal(undefined);
    expect(new Headers(calls[1].init?.headers).get('Authorization')).to.equal('Bearer memory-only');
    expect(new Headers(calls[1].init?.headers).get('X-WeTTY-Client')).to.equal('1');
    expect(calls.every(({ init }) => init?.cache === 'no-store' && init.credentials === 'same-origin')).to.equal(true);
    expect(storageGet.called || storageSet.called).to.equal(false);
    expect(document.cookie).to.equal('old=unrelated');
    expect(window.location.search).to.equal('');
  });

  it('refuses authorized requests without a token', async () => {
    let error: unknown;
    try {
      await auth.request('/backend');
    } catch (caught) {
      error = caught;
    }
    expect(error).to.be.instanceOf(AuthenticationRequired);
    expect(calls).to.have.length(0);
  });

  it("shows the server's reason when it cannot start a visit", async () => {
    const detail = 'Too many people are signed in. Try again later.';
    const full = new VisitAuth('/wetty', () =>
      Promise.resolve(
        new Response(JSON.stringify({ status: 503, code: 'authentication-full', detail }), {
          status: 503,
          headers: { 'Content-Type': 'application/json' },
        }),
      ),
    );
    dispose = mountSignIn(root, full, () => Promise.reject(new Error('must not authenticate')));
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(detail);
    expect(full.token).to.equal(undefined);
    full.clear();
  });

  it('points rejected proxy logins to the gateway rather than asking for a password', async () => {
    loginStatus = 401;
    dispose = mountSignIn(root, auth, () => Promise.reject(new Error('must not authenticate')));
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(
      'No trusted identity was provided. Sign in through the configured authentication gateway.',
    );
    expect(auth.token).to.equal(undefined);
  });

  it('requires a deliberate reconnect after logout', async () => {
    const open = async (): Promise<void> => {
      await auth.request('/backend');
    };
    dispose = mountSignIn(root, auth, open);
    await flush();
    await auth.logout();
    expect(auth.token).to.equal(undefined);
    expect(forgotten).to.deep.equal(['/wetty/auth/login']);
    expect(expired.calledOnce).to.equal(true);
    const logout = calls.find(({ path }) => path.endsWith('/auth/logout'))!;
    expect(new Headers(logout.init?.headers).get('Authorization')).to.equal('Bearer memory-only');
    dispose();
    calls = [];
    dispose = mountSignIn(root, auth, open, false);
    await flush();
    expect(calls).to.have.length(0);
    expect(root.textContent).to.contain('Signed out');
    root.querySelector('button')!.click();
    await flush();
    expect(calls.map(({ path }) => path)).to.deep.equal(['/wetty/auth/login', '/wetty/backend']);
  });

  it('expires 401 once, clears memory and never retries requests without a token', async () => {
    await auth.login();
    backendStatus = 401;
    let errors = 0;
    try {
      await auth.request('/backend');
    } catch (error) {
      if (error instanceof AuthenticationRequired) errors += 1;
    }
    try {
      await auth.request('/backend');
    } catch (error) {
      if (error instanceof AuthenticationRequired) errors += 1;
    }
    expect(errors).to.equal(2);
    // Only signing out does that: here the proxy's sign-in may still be good.
    expect(forgotten).to.deep.equal([]);
    expect(expired.calledOnce).to.equal(true);
    expect(auth.token).to.equal(undefined);
    expect(calls.filter(({ path }) => path.endsWith('/backend'))).to.have.length(1);
  });

  it('keeps the visit when one request is refused with 403', async () => {
    await auth.login();
    backendStatus = 403;
    expect((await auth.request('/backend')).status).to.equal(403);
    expect(auth.token).to.equal('memory-only');
    expect(expired.called).to.equal(false);
  });

  it('expires visit memory at the server deadline', async () => {
    const clock = sinon.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    await auth.login();
    clock.tick(3_600_000);
    expect(auth.token).to.equal(undefined);
    expect(expired.calledOnce).to.equal(true);
    clock.restore();
  });
});
