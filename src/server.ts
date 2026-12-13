/**
 * Create WeTTY server
 * @module WeTTy
 *
 * The HTTP and Socket.IO server is written in Rust (`crates/server`) and
 * loaded as a native addon; this module keeps the JavaScript API.
 */
import { sshDefault, serverDefault, forceSSHDefault, defaultCommand } from './server/config/defaults.js';
import { isDev } from './server/config/environment.js';
import { buildDir, loadAddon } from './server/native/addon.js';
import { level } from './server/observability/logger.js';
import type { SSH, SSL, Server } from './server/config/types.js';
import type { ServerHandle } from './server/native/addon.js';

export * from './server/config/types.js';
export type { ServerHandle } from './server/native/addon.js';
export { logger as getLogger } from './server/observability/logger.js';

const optional = (value: string | undefined): string | undefined => (value === '' ? undefined : value);

/**
 * Starts WeTTy Server
 * @name startServer
 * @returns Promise that resolves once the server is listening
 */
export const start = (
  ssh: SSH = sshDefault,
  serverConf: Server = serverDefault,
  command: string = defaultCommand,
  forcessh: boolean = forceSSHDefault,
  ssl?: SSL,
): Promise<ServerHandle> =>
  loadAddon().start({
    ssh: {
      user: ssh.user,
      host: ssh.host,
      auth: ssh.auth,
      port: ssh.port,
      knownHosts: ssh.knownHosts,
      allowRemoteHosts: ssh.allowRemoteHosts,
      allowRemoteCommand: ssh.allowRemoteCommand,
      pass: optional(ssh.pass),
      key: optional(ssh.key),
      config: optional(ssh.config),
    },
    server: {
      base: serverConf.base,
      port: serverConf.port,
      host: serverConf.host,
      socket: typeof serverConf.socket === 'string' ? optional(serverConf.socket) : undefined,
      title: serverConf.title,
      allowIframe: serverConf.allowIframe,
      pingInterval: serverConf.pingInterval,
      pingTimeout: serverConf.pingTimeout,
      allowedOrigins: serverConf.allowedOrigins ?? [],
      allowMissingOrigin: serverConf.allowMissingOrigin ?? false,
    },
    command,
    forceSsh: forcessh,
    ssl,
    logLevel: level(),
    buildDir,
    development: isDev,
  });

/**
 * Starts WeTTy Server. The server is standalone: `app` is ignored.
 *
 * @deprecated WeTTY no longer runs on Express, so it can't add routes to an
 *   existing app. Use {@link start}, and put a reverse proxy in front of both.
 */
export function decorateServerWithSsh(
  _app: unknown,
  ssh: SSH = sshDefault,
  serverConf: Server = serverDefault,
  command: string = defaultCommand,
  forcessh: boolean = forceSSHDefault,
  ssl?: SSL,
): Promise<ServerHandle> {
  return start(ssh, serverConf, command, forcessh, ssl);
}
