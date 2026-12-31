/* eslint-disable max-classes-per-file -- credential owner and its typed authentication error */
import { notice } from './dom';
import { responseError } from './errors';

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
 * but WeTTY never creates or uses a cookie to restore a visit. */
export class VisitAuth {
  #token: string | undefined;
  #expiry: ReturnType<typeof setTimeout> | undefined;
  #generation = 0;
  #requests = new Set<AbortController>();

  constructor(
    readonly base: string,
    private readonly fetcher: typeof fetch = window.fetch.bind(window),
    private readonly onExpired: () => void = () => undefined,
    private readonly forgetProxy: (url: string) => Promise<void> = forgetPassword,
  ) {}

  get token(): string | undefined {
    return this.#token;
  }

  async login(): Promise<LoginResult> {
    const generation = this.#generation;
    const response = await this.fetcher(`${this.base}/auth/login`, {
      method: 'POST',
      cache: 'no-store',
      credentials: 'same-origin',
    }).catch(() => {
      throw new Error('Cannot reach the sign-in service. Check your network connection and retry.');
    });
    if (response.status === 401) throw new AuthenticationRequired();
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

  /** Ends the visit here and on the server, and has the browser forget the proxy's password. */
  async logout(): Promise<void> {
    const token = this.#token;
    this.expire();
    if (token === undefined) return;
    try {
      await this.#revoke(token);
    } finally {
      await this.forgetProxy(`${this.base}/auth/login`);
    }
  }

  async #revoke(token: string): Promise<void> {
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

/**
 * Replaces the HTTP Basic password the browser holds for the proxy with one that is wrong, so the
 * next sign-in asks for it. Browsers offer no other way, and only `XMLHttpRequest` takes a password
 * without prompting. A proxy that signs visitors in some other way ignores it.
 */
async function forgetPassword(url: string): Promise<void> {
  await new Promise<void>((resolve) => {
    const request = new XMLHttpRequest();
    request.open('GET', url, true, 'signed-out', 'signed-out');
    request.onloadend = () => {
      resolve();
    };
    request.send();
  });
}

/** Signs in through the authenticating proxy, which already knows who the visitor is. */
export function mountAuth(
  root: HTMLElement,
  auth: VisitAuth,
  onAuthenticated: (login: LoginResult) => Promise<void>,
  autoConnect = true,
): () => void {
  let disposed = false;
  const isDisposed = (): boolean => disposed;
  let busy = false;
  const submit = document.createElement('button');
  submit.type = 'submit';
  submit.textContent = 'Sign in';
  const card = notice('form', submit);
  const form = card.element;
  card.show('Signed out', 'Sign in to open your terminal again.');
  root.replaceChildren(form);

  async function login(): Promise<void> {
    if (busy || isDisposed()) return;
    busy = true;
    submit.disabled = true;
    card.show('Signing in', 'Connecting…');
    try {
      const result = await auth.login();
      if (isDisposed()) return;
      card.show('Signing in', 'Opening terminal…');
      await onAuthenticated(result);
    } catch (error) {
      if (isDisposed()) return;
      if (error instanceof AuthenticationRequired) {
        card.show(
          "Can't sign in",
          'No trusted identity was provided. Sign in through the configured authentication gateway.',
        );
      } else {
        card.show(
          "Can't sign in",
          error instanceof Error ? error.message : 'Cannot connect. Check your network connection and retry.',
        );
      }
    } finally {
      busy = false;
      if (!isDisposed()) submit.disabled = false;
    }
  }

  form.addEventListener('submit', (event) => {
    event.preventDefault();
    void login();
  });
  if (autoConnect) void login();
  return () => {
    disposed = true;
    form.remove();
  };
}
