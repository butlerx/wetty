/**
 * Create WeTTY server
 * @module WeTTy
 *
 * The HTTP and terminal server is written in Rust (`crates/server`) and
 * loaded as a native addon (`crates/node`); this module keeps the JavaScript API.
 */
import { isDev } from './server/config/environment.js';
import { buildDir, loadAddon } from './server/native/addon.js';
import { defaultLogLevel } from './server/observability/logger.js';
import type { Authentication, Rex, SSH, SSL, Server } from './server/config/types.js';
import type { ServerHandle } from './server/native/addon.js';

export * from './server/config/types.js';
export type { ServerHandle } from './server/native/addon.js';
export { logger as getLogger } from './server/observability/logger.js';

/** Every named field of `T`, so that the compiler notices one missing from a list below. */
type Fields<T> = Record<keyof { [K in keyof T as string extends K ? never : K]: T[K] }, true>;

const sshFields: Fields<SSH> = {
  user: true,
  host: true,
  auth: true,
  port: true,
  knownHosts: true,
  allowRemoteHosts: true,
  allowRemoteCommand: true,
  pass: true,
  key: true,
  config: true,
};
const sslFields: Fields<SSL> = { key: true, cert: true };
const rexFields: Fields<Rex> = { ownershipFile: true, shell: true, userSockets: true };
const authFields: Fields<Authentication> = {
  mode: true,
  trustedProxies: true,
  header: true,
  users: true,
  sessionTimeout: true,
  allowSharedCommand: true,
};
const serverFields: Fields<Server> = {
  port: true,
  host: true,
  socket: true,
  title: true,
  base: true,
  allowIframe: true,
  frameAncestors: true,
  pingInterval: true,
  pingTimeout: true,
  transport: true,
  allowedOrigins: true,
  allowMissingOrigin: true,
  backend: true,
  rex: true,
  auth: true,
};

/**
 * A plain object with the fields of `source`, read by name: the addon lists an
 * object's own properties, which would leave out a class's getters, and with
 * them a certificate or who may sign in. An `undefined` one is left out, as the
 * addon would read it as `null`.
 */
function plain<T extends object>(source: T | null | undefined, fields: Fields<T>): T | undefined {
  if (source === undefined || source === null) return undefined;
  return Object.fromEntries(
    Object.keys(fields)
      .map((name) => [name, source[name as keyof T]])
      .filter(([, value]) => value !== undefined),
  ) as T;
}

function plainServer(source: Server | undefined): Server | undefined {
  const server = plain(source, serverFields);
  return (
    server && {
      ...server,
      // `true` has always meant TCP here. A config file that says it is refused.
      socket: typeof server.socket === 'string' ? server.socket : false,
      rex: plain(server.rex, rexFields),
      auth: plain(server.auth, authFields),
    }
  );
}

/**
 * Starts WeTTy Server
 *
 * An argument left out comes from the environment as a whole: without `ssh`,
 * `SSHHOST` and the rest apply, and without `serverConf`, `ALLOWEDORIGINS`,
 * `AUTHMODE` and the rest. One that is given is used as it is: a field it
 * leaves out has its default, whatever the environment says. `ssl` never comes
 * from the environment.
 * @name startServer
 * @returns Promise that resolves once the server is listening
 */
export const start = (
  ssh?: SSH,
  serverConf?: Server,
  command?: string,
  forcessh?: boolean,
  ssl?: SSL,
): Promise<ServerHandle> =>
  loadAddon().start({
    ssh: plain(ssh, sshFields),
    server: plainServer(serverConf),
    command,
    forceSsh: forcessh,
    ssl: plain(ssl, sslFields),
    env: { ...process.env },
    logLevel: defaultLogLevel,
    buildDir,
    development: isDev,
  });
