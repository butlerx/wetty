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
import type { SSH, SSL, Server } from './server/config/types.js';
import type { ServerHandle } from './server/native/addon.js';

export * from './server/config/types.js';
export type { ServerHandle } from './server/native/addon.js';
export { logger as getLogger } from './server/observability/logger.js';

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
    ssh,
    // `true` has always meant TCP here. A config file that says it is refused.
    server: serverConf && {
      ...serverConf,
      socket: typeof serverConf.socket === 'string' ? serverConf.socket : false,
    },
    command,
    forceSsh: forcessh,
    ssl,
    logLevel: defaultLogLevel,
    buildDir,
    development: isDev,
  });
