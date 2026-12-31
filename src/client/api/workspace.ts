import { responseError } from '../wetty/errors';
import type { VisitAuth } from '../wetty/auth';
import type { Action, SessionList, SessionView } from '../wetty/workspace/types';

/** What the browser asks of the server's Rex workspace. Every call throws an error fit to show the visitor. */
export interface WorkspaceApi {
  list(): Promise<SessionList>;
  view(id: string): Promise<SessionView>;
  create(): Promise<SessionView>;
  act(id: string, action: Action): Promise<SessionView>;
  remove(id: string): Promise<void>;
  /** Reopens what was closed last. */
  undo(): Promise<SessionView>;
}

const UNAVAILABLE =
  'Cannot load or update the workspace. If this continues, ask the administrator to check Rex and the server logs.';

const sessionPath = (id: string): string => `/workspace/${encodeURIComponent(id)}`;

export function createWorkspaceApi(auth: Pick<VisitAuth, 'request'>): WorkspaceApi {
  async function json<T>(path: string, init?: RequestInit): Promise<T> {
    const response = await auth.request(path, init);
    if (!response.ok) throw await responseError(response, UNAVAILABLE);
    return (await response.json()) as T;
  }

  const post = async (path: string, body: object): Promise<SessionView> =>
    json<SessionView>(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });

  return {
    list: async () => json<SessionList>('/workspace'),
    view: async (id) => json<SessionView>(sessionPath(id)),
    create: async () => post('/workspace', {}),
    act: async (id, action) => post(sessionPath(id), action),
    async remove(id): Promise<void> {
      const response = await auth.request(sessionPath(id), { method: 'DELETE' });
      if (response.status !== 204) throw await responseError(response, 'Cannot delete the session. Try again.');
    },
    async undo(): Promise<SessionView> {
      const response = await auth.request('/workspace/undo', { method: 'POST' });
      if (response.status === 404) throw new Error('Rex no longer has it, so it can’t be reopened.');
      if (!response.ok) throw await responseError(response, 'Cannot reopen it. Try again.');
      return (await response.json()) as SessionView;
    },
  };
}
