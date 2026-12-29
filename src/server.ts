/**
 * Create WeTTY server
 * @module WeTTy
 *
 * The HTTP and terminal server is written in Rust (`crates/server`) and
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
      frameAncestors: serverConf.frameAncestors ?? [],
      pingInterval: serverConf.pingInterval,
      pingTimeout: serverConf.pingTimeout,
      transport: serverConf.transport,
      allowedOrigins: serverConf.allowedOrigins ?? [],
      allowMissingOrigin: serverConf.allowMissingOrigin ?? false,
      backend: serverConf.backend,
      rexSocket: serverConf.rexSocket,
      rexOwnershipFile: serverConf.rexOwnershipFile,
      rexUserSockets: Object.entries(serverConf.rexUserSockets ?? {}).map(([username, socket]) => ({
        username,
        socket,
      })),
      authMode: serverConf.authMode,
      pamService: serverConf.pamService,
      trustedProxies: serverConf.trustedProxies,
      authSessionTimeout: serverConf.authSessionTimeout,
      allowInsecureAuth: serverConf.allowInsecureAuth,
    },
    command,
    forceSsh: forcessh,
    ssl,
    logLevel: level(),
    buildDir,
    development: isDev,
  });
