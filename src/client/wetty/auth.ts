/* eslint-disable max-classes-per-file -- credential owner and its typed authentication error */
import { responseError } from './errors';

export interface AuthMode {
  mode: 'pam' | 'proxy' | 'disabled';
  required: boolean;
}

export interface LoginResult {
  token: string;
  username: string;
  expires_in: number;
}

export class AuthenticationRequired extends Error {
  constructor() {
    super('Your sign-in is missing, expired, or was revoked. Sign in again.');
  }
}

/** A memory-only visit credential. Existing same-origin proxy cookies may transit,
 * but WeTTY never creates or uses a cookie to restore a PAM-authenticated visit. */
export class VisitAuth {
  #token: string | undefined;
  #expiry: ReturnType<typeof setTimeout> | undefined;
  #generation = 0;
  #requests = new Set<AbortController>();

  constructor(
    readonly base: string,
    private readonly fetcher: typeof fetch = window.fetch.bind(window),
    private readonly onExpired: () => void = () => undefined,
  ) {}

  get token(): string | undefined {
    return this.#token;
  }

  async discover(): Promise<AuthMode> {
    const response = await this.fetcher(`${this.base}/auth`, { cache: 'no-store', credentials: 'same-origin' }).catch(
      () => {
        throw new Error('Cannot reach the sign-in service. Check your network connection and retry.');
      },
    );
    if (!response.ok) {
      throw await responseError(
        response,
        'The sign-in service is unavailable. Retry or ask the administrator to check the server logs.',
      );
    }
    const mode = (await response.json()) as AuthMode;
    if (!['pam', 'proxy', 'disabled'].includes(mode.mode)) throw new Error('Unsupported authentication mode.');
    return mode;
  }

  async login(credentials: { username?: string; password?: string } = {}): Promise<LoginResult> {
    const generation = this.#generation;
    const response = await this.fetcher(`${this.base}/auth/login`, {
      method: 'POST',
      cache: 'no-store',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(credentials),
    }).catch(() => {
      throw new Error('Cannot reach the sign-in service. Check your network connection and retry.');
    });
    if (response.status === 401) throw new AuthenticationRequired();
    if (response.status === 429) {
      const retry = Number(response.headers.get('retry-after'));
      const seconds = Number.isInteger(retry) && retry > 0 && retry <= 3600 ? retry : 60;
      throw new Error(`Too many sign-in attempts. Wait ${String(seconds)} seconds before trying again.`);
    }
    if (!response.ok) {
      throw await responseError(
        response,
        'The sign-in service is unavailable. Ask the administrator to check the authentication configuration and server logs.',
      );
    }
    const result = (await response.json()) as LoginResult;
    if (
      !result.token ||
      typeof result.username !== 'string' ||
      !Number.isFinite(result.expires_in) ||
      result.expires_in <= 0
    ) {
      throw new Error('Invalid sign-in response.');
    }
    if (generation !== this.#generation) throw new AuthenticationRequired();
    this.#token = result.token;
    clearTimeout(this.#expiry);
    this.#expiry = setTimeout(
      () => {
        this.expire();
      },
      Math.min(result.expires_in * 1000, 2_147_483_647),
    );
    return result;
  }

  async request(path: string, init: RequestInit = {}): Promise<Response> {
    if (this.#token === undefined) throw new AuthenticationRequired();
    const generation = this.#generation;
    const controller = new AbortController();
    this.#requests.add(controller);
    const headers = new Headers(init.headers);
    headers.set('Authorization', `Bearer ${this.#token}`);
    try {
      const response = await this.fetcher(`${this.base}${path}`, {
        ...init,
        headers,
        cache: 'no-store',
        credentials: 'same-origin',
        signal: controller.signal,
      });
      if (generation !== this.#generation) throw new AuthenticationRequired();
      // A 403 refuses this one request, such as its origin; the visit is still signed in.
      if (response.status === 401) {
        this.expire();
        throw new AuthenticationRequired();
      }
      return response;
    } catch (error) {
      if (generation !== this.#generation || error instanceof AuthenticationRequired) {
        throw new AuthenticationRequired();
      }
      throw new Error('Cannot reach WeTTY. Check your network connection and retry.');
    } finally {
      this.#requests.delete(controller);
    }
  }

  expire(): void {
    const hadToken = this.#token !== undefined;
    this.clear();
    if (hadToken) this.onExpired();
  }

  clear(): void {
    this.#generation += 1;
    this.#token = undefined;
    clearTimeout(this.#expiry);
    for (const request of this.#requests) request.abort();
    this.#requests.clear();
  }

  async logout(): Promise<void> {
    const token = this.#token;
    this.expire();
    if (token === undefined) return;
    const response = await this.fetcher(`${this.base}/auth/logout`, {
      method: 'POST',
      cache: 'no-store',
      credentials: 'same-origin',
      headers: { Authorization: `Bearer ${token}` },
    });
    if (!response.ok && response.status !== 401) {
      throw new Error('Local sign-out complete; server revocation failed.');
    }
  }
}

/** Auth discovery is the only request before sign-in; PAM never auto-submits. */
export function mountAuth(
  root: HTMLElement,
  auth: VisitAuth,
  onAuthenticated: (login: LoginResult) => Promise<void>,
  autoConnect = true,
): () => void {
  let disposed = false;
  const isDisposed = (): boolean => disposed;
  let busy = false;
  let mode: AuthMode | undefined;
  const form = document.createElement('form');
  form.className = 'auth-form';
  const heading = document.createElement('h1');
  heading.textContent = 'WeTTY';
  const description = document.createElement('p');
  description.textContent = 'Sign in to open your terminal.';
  const status = document.createElement('p');
  status.setAttribute('role', 'status');
  status.textContent = 'Checking sign-in service…';
  const fields = document.createElement('div');
  const username = document.createElement('input');
  username.name = 'username';
  username.autocomplete = 'username';
  username.required = true;
  const password = document.createElement('input');
  password.name = 'password';
  password.type = 'password';
  password.autocomplete = 'current-password';
  password.required = true;
  for (const [text, input] of [
    ['Username', username],
    ['Password', password],
  ] as const) {
    const label = document.createElement('label');
    label.append(document.createTextNode(text), input);
    fields.append(label);
  }
  fields.hidden = true;
  const submit = document.createElement('button');
  submit.type = 'submit';
  submit.textContent = 'Sign in';
  submit.disabled = true;
  form.append(heading, description, fields, status, submit);
  root.replaceChildren(form);

  async function login(): Promise<void> {
    if (busy || isDisposed() || mode === undefined) return;
    busy = true;
    submit.disabled = true;
    status.textContent = 'Signing in…';
    // Clear the password input immediately. It is only sent to the login endpoint.
    const pending = auth.login(mode.mode === 'pam' ? { username: username.value, password: password.value } : {});
    password.value = '';
    try {
      const result = await pending;
      if (isDisposed()) return;
      status.textContent = 'Opening terminal…';
      await onAuthenticated(result);
    } catch (error) {
      if (isDisposed()) return;
      if (error instanceof AuthenticationRequired) {
        status.textContent =
          mode.mode === 'pam'
            ? 'Sign-in failed. Check your username and password, then try again.'
            : 'No trusted identity was provided. Sign in through the configured authentication gateway.';
      } else {
        status.textContent =
          error instanceof Error ? error.message : 'Cannot connect. Check your network connection and retry.';
      }
      password.focus();
    } finally {
      busy = false;
      if (!isDisposed()) submit.disabled = false;
    }
  }

  async function discover(): Promise<void> {
    submit.disabled = true;
    status.textContent = 'Checking sign-in service…';
    try {
      mode = await auth.discover();
      if (isDisposed()) return;
      fields.hidden = mode.mode !== 'pam';
      submit.textContent = mode.mode === 'pam' ? 'Sign in' : 'Connect';
      submit.disabled = false;
      status.textContent = mode.mode === 'pam' ? 'Sign in for this visit.' : 'Connecting…';
      if (mode.mode === 'pam') username.focus();
      else if (autoConnect) await login();
      else status.textContent = 'Signed out. Connect to start a new visit.';
    } catch (error) {
      if (isDisposed()) return;
      status.textContent = error instanceof Error ? error.message : 'Sign-in service unavailable. Retry to connect.';
      submit.textContent = 'Retry';
      submit.disabled = false;
    }
  }

  form.addEventListener('submit', (event) => {
    event.preventDefault();
    if (mode === undefined) void discover();
    else void login();
  });
  void discover();
  return () => {
    disposed = true;
    password.value = '';
    form.remove();
  };
}
