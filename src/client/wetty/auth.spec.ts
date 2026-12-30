/* eslint-disable @typescript-eslint/no-non-null-assertion -- required elements in the fixed test fixture */
import { expect } from 'chai';
import { JSDOM } from 'jsdom';
import 'mocha';
import * as sinon from 'sinon';

import { AuthenticationRequired, mountAuth, VisitAuth } from './auth';

const flush = async (): Promise<void> =>
  new Promise((resolve) => {
    setImmediate(resolve);
  });
const json = (data: unknown, status = 200): Response => new Response(JSON.stringify(data), { status });

describe('visit authentication', () => {
  let dom: JSDOM;
  let auth: VisitAuth;
  let dispose: (() => void) | undefined;
  let calls: { path: string; init?: RequestInit }[];
  let mode: 'pam' | 'proxy' | 'disabled';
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
    mode = 'pam';
    backendStatus = 200;
    loginStatus = 200;
    expired = sinon.spy();
    const fetcher: typeof fetch = (input, init) => {
      if (typeof input !== 'string') throw new Error('Expected relative request path');
      const path = input;
      calls.push({ path, init });
      if (path.endsWith('/auth')) return Promise.resolve(json({ mode, required: mode !== 'disabled' }));
      if (path.endsWith('/auth/login')) {
        return Promise.resolve(json({ token: 'memory-only', username: 'alice', expires_in: 3600 }, loginStatus));
      }
      if (path.endsWith('/auth/logout')) return Promise.resolve(new Response(null, { status: 204 }));
      return Promise.resolve(json({ backend: 'rex', username: 'alice' }, backendStatus));
    };
    auth = new VisitAuth('/wetty', fetcher, expired);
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

  it('does not request a backend or transport before a fresh PAM form submission, and never persists credentials', async () => {
    const storageGet = sinon.spy(dom.window.Storage.prototype, 'getItem');
    const storageSet = sinon.spy(dom.window.Storage.prototype, 'setItem');
    dom.window.document.cookie = 'old=unrelated';
    dispose = mountAuth(root, auth, async () => {
      await auth.request('/backend');
    });
    await flush();
    expect(calls.map(({ path }) => path)).to.deep.equal(['/wetty/auth']);
    expect(auth.token).to.equal(undefined);
    const username = root.querySelector<HTMLInputElement>('[name="username"]')!;
    const password = root.querySelector<HTMLInputElement>('[name="password"]')!;
    username.value = 'alice';
    password.value = 'secret';
    root.querySelector('form')!.dispatchEvent(new dom.window.Event('submit', { cancelable: true }));
    expect(password.value).to.equal('');
    await flush();
    expect(calls.map(({ path }) => path)).to.deep.equal(['/wetty/auth', '/wetty/auth/login', '/wetty/backend']);
    expect(calls[1].init?.body).to.equal('{"username":"alice","password":"secret"}');
    expect(new Headers(calls[2].init?.headers).get('Authorization')).to.equal('Bearer memory-only');
    expect(calls.every(({ init }) => init?.cache === 'no-store' && init.credentials === 'same-origin')).to.equal(true);
    expect(storageGet.called || storageSet.called).to.equal(false);
    expect(document.cookie).to.equal('old=unrelated');
    expect(window.location.search).to.equal('');
  });

  it('refuses authorized requests without a token and uses generic login errors', async () => {
    let error: unknown;
    try {
      await auth.request('/backend');
    } catch (caught) {
      error = caught;
    }
    expect(error).to.be.instanceOf(AuthenticationRequired);
    expect(calls).to.have.length(0);
    loginStatus = 401;
    dispose = mountAuth(root, auth, async () => {
      await auth.request('/backend');
    });
    await flush();
    root.querySelector('form')!.dispatchEvent(new dom.window.Event('submit', { cancelable: true }));
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(
      'Sign-in failed. Check your username and password, then try again.',
    );
    expect(calls.some(({ path }) => path.endsWith('/backend'))).to.equal(false);
    expect(auth.token).to.equal(undefined);
  });

  it('shows the retry delay for rate-limited login without treating it as bad credentials', async () => {
    const limited = new VisitAuth('/wetty', (input) =>
      Promise.resolve(
        typeof input === 'string' && input.endsWith('/auth')
          ? json({ mode: 'pam', required: true })
          : new Response(JSON.stringify({ status: 429, code: 'authentication-rate-limited', detail: 'Rate limited' }), {
              status: 429,
              headers: { 'Content-Type': 'application/json', 'Retry-After': '37' },
            }),
      ),
    );
    dispose = mountAuth(root, limited, () => Promise.reject(new Error('must not authenticate')));
    await flush();
    root.querySelector('form')!.dispatchEvent(new dom.window.Event('submit', { cancelable: true }));
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(
      'Too many sign-in attempts. Wait 37 seconds before trying again.',
    );
    expect(limited.token).to.equal(undefined);
    limited.clear();
  });

  (
    [
      [500, 'authentication-unavailable', 'Ask the administrator to check the PAM policy.'],
      [403, 'authentication-insecure-transport', 'Password sign-in requires HTTPS.'],
    ] as const
  ).forEach(([status, code, detail]) => {
    it(`shows ${code} errors instead of suggesting another password attempt`, async () => {
      const unavailable = new VisitAuth('/wetty', (input) =>
        Promise.resolve(
          typeof input === 'string' && input.endsWith('/auth')
            ? json({ mode: 'pam', required: true })
            : new Response(JSON.stringify({ status, code, detail }), {
                status,
                headers: { 'Content-Type': 'application/json' },
              }),
        ),
      );
      dispose = mountAuth(root, unavailable, () => Promise.reject(new Error('must not authenticate')));
      await flush();
      root.querySelector('form')!.dispatchEvent(new dom.window.Event('submit', { cancelable: true }));
      await flush();
      expect(root.querySelector('[role="status"]')?.textContent).to.equal(detail);
      expect(unavailable.token).to.equal(undefined);
      dispose();
      unavailable.clear();
    });
  });

  it('points rejected proxy logins to the gateway rather than asking for a password', async () => {
    mode = 'proxy';
    loginStatus = 401;
    dispose = mountAuth(root, auth, () => Promise.reject(new Error('must not authenticate')));
    await flush();
    expect(root.querySelector('[role="status"]')?.textContent).to.equal(
      'No trusted identity was provided. Sign in through the configured authentication gateway.',
    );
    expect(auth.token).to.equal(undefined);
  });

  it('automatically logs in proxy/disabled modes with an empty body but requires a deliberate reconnect after logout', async () => {
    mode = 'proxy';
    dispose = mountAuth(root, auth, async () => {
      await auth.request('/backend');
    });
    await flush();
    expect(calls[1].init?.body).to.equal('{}');
    expect(root.querySelector<HTMLElement>('form > div')?.hidden).to.equal(true);
    await auth.logout();
    expect(auth.token).to.equal(undefined);
    expect(expired.calledOnce).to.equal(true);
    const logout = calls.find(({ path }) => path.endsWith('/auth/logout'))!;
    expect(new Headers(logout.init?.headers).get('Authorization')).to.equal('Bearer memory-only');
    dispose();
    calls = [];
    mode = 'disabled';
    dispose = mountAuth(
      root,
      auth,
      async () => {
        await auth.request('/backend');
      },
      false,
    );
    await flush();
    expect(calls.map(({ path }) => path)).to.deep.equal(['/wetty/auth']);
    expect(root.textContent).to.contain('Signed out.');
    root.querySelector('form')!.dispatchEvent(new dom.window.Event('submit', { cancelable: true }));
    await flush();
    expect(calls[1].init?.body).to.equal('{}');
  });

  it('expires 401 once, clears memory and never retries requests without a token', async () => {
    await auth.login({ username: 'alice', password: 'secret' });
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
    expect(expired.calledOnce).to.equal(true);
    expect(auth.token).to.equal(undefined);
    expect(calls.filter(({ path }) => path.endsWith('/backend'))).to.have.length(1);
  });

  it('keeps the visit when one request is refused with 403', async () => {
    await auth.login({ username: 'alice', password: 'secret' });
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

  it('a separate page visit has no token, even when the earlier visit remains signed in', async () => {
    await auth.login();
    const fresh = new VisitAuth('/wetty', () => Promise.resolve(json({ mode: 'pam', required: true })));
    dispose = mountAuth(root, fresh, () => Promise.reject(new Error('must not run')));
    await flush();
    expect(fresh.token).to.equal(undefined);
    expect(root.querySelector<HTMLElement>('form > div')?.hidden).to.equal(false);
    fresh.clear();
  });
});
