import { readFile } from 'node:fs/promises';
import path from 'path';
import JSON5 from 'json5';
import { sshDefault, serverDefault, forceSSHDefault, defaultCommand, defaultLogLevel } from './defaults.js';
import type { Authentication, Config, Rex, SSH, Server, SSL } from './types.js';
import type winston from 'winston';
import type { Arguments } from 'yargs';

type confValue =
  boolean | string | number | string[] | Record<string, string> | undefined | Authentication | Rex | SSH | Server | SSL;

const cloneSSH = (ssh: SSH): SSH => ({ ...ssh });
const cloneServer = (server: Server): Server => ({
  ...server,
  allowedOrigins: server.allowedOrigins === undefined ? undefined : [...server.allowedOrigins],
  auth:
    server.auth === undefined
      ? undefined
      : {
          ...server.auth,
          trustedProxies: server.auth.trustedProxies === undefined ? undefined : [...server.auth.trustedProxies],
          users: server.auth.users === undefined ? undefined : { ...server.auth.users },
        },
  rex:
    server.rex === undefined
      ? undefined
      : {
          ...server.rex,
          userSockets: server.rex.userSockets === undefined ? undefined : { ...server.rex.userSockets },
        },
});

/**
 * Cast given value to boolean
 *
 * @param value - variable to cast
 * @returns variable cast to boolean
 */
function ensureBoolean(value: confValue): boolean {
  switch (value) {
    case true:
    case 'true':
    case 1:
    case '1':
    case 'on':
    case 'yes':
      return true;
    default:
      return false;
  }
}

function parseLogLevel(confLevel: typeof winston.level, optsLevel: unknown): typeof winston.level {
  const logLevel = optsLevel === undefined || typeof optsLevel !== 'string' ? confLevel : optsLevel;
  return ['error', 'warn', 'info', 'http', 'verbose', 'debug', 'silly'].includes(logLevel) ? logLevel : defaultLogLevel;
}

/**
 * Load JSON5 config from file and merge with default args
 * If no path is provided the default config is returned
 *
 * @param filepath - path to config to load
 * @returns loaded configuration
 */
export async function loadConfigFile(filepath?: string): Promise<Config> {
  if (filepath === undefined) {
    return {
      ssh: cloneSSH(sshDefault),
      server: cloneServer(serverDefault),
      command: defaultCommand,
      forceSSH: forceSSHDefault,
      logLevel: defaultLogLevel,
    };
  }
  const content = await readFile(path.resolve(filepath));
  const parsed: Partial<{
    ssh: Partial<SSH>;
    server: Partial<Server>;
    command: string;
    forceSSH: confValue;
    ssl: SSL;
    logLevel: unknown;
  }> = JSON5.parse(content.toString());
  return {
    ssh: cloneSSH({ ...sshDefault, ...parsed.ssh }),
    server: cloneServer({
      ...serverDefault,
      ...parsed.server,
      auth: { ...serverDefault.auth, ...parsed.server?.auth },
      rex: { ...serverDefault.rex, ...parsed.server?.rex },
    }),
    command: parsed.command ?? defaultCommand,
    forceSSH: parsed.forceSSH === undefined ? forceSSHDefault : ensureBoolean(parsed.forceSSH),
    ssl: parsed.ssl,
    logLevel: parseLogLevel(defaultLogLevel, parsed.logLevel),
  };
}

/**
 * Merge 2 objects removing undefined fields
 *
 * @param target - base object
 * @param source - object to get new values from
 * @returns merged object
 *
 */
const objectAssign = <T extends object>(target: T, source: Record<string, confValue>): T => ({
  ...target,
  ...Object.fromEntries(Object.entries(source).filter(([, value]) => value !== undefined)),
});

/**
 * Merge CLI arguments with config object
 *
 * @param opts - Object containing cli args
 * @param config - Config object
 * @returns merged configuration
 *
 */
export function mergeCliConf(opts: Arguments, config: Config): Config {
  const ssl: Partial<SSL> = {
    key: opts['ssl-key'] as string | undefined,
    cert: opts['ssl-cert'] as string | undefined,
    ...config.ssl,
  };
  const ssh = objectAssign<SSH>(config.ssh, {
    user: opts['ssh-user'],
    host: opts['ssh-host'],
    auth: opts['ssh-auth'],
    port: opts['ssh-port'],
    pass: opts['ssh-pass'],
    key: opts['ssh-key'],
    allowRemoteHosts: opts['allow-remote-hosts'],
    allowRemoteCommand: opts['allow-remote-command'],
    config: opts['ssh-config'],
    knownHosts: opts['known-hosts'],
  } as Record<string, confValue>);
  const server = cloneServer(
    objectAssign<Server>(config.server, {
      base: opts.base,
      host: opts.host,
      socket: opts.socket,
      port: opts.port,
      title: opts.title,
      allowIframe: opts['allow-iframe'],
      frameAncestors: opts['frame-ancestor'],
      pingInterval: opts['ping-interval'],
      pingTimeout: opts['ping-timeout'],
      transport: opts.transport,
      allowedOrigins: opts['allowed-origin'],
      allowMissingOrigin: opts['allow-missing-origin'],
      backend: opts.backend,
      rex: objectAssign<Rex>(config.server.rex ?? {}, {
        ownershipFile: opts['rex-ownership-file'],
        shell: opts['rex-shell'],
      } as Record<string, confValue>),
      auth: objectAssign<Authentication>(config.server.auth ?? {}, {
        mode: opts['auth-mode'],
        trustedProxies: opts['trusted-proxy'],
        header: opts['auth-header'],
        sessionTimeout: opts['auth-session-timeout'],
        allowSharedCommand: opts['allow-shared-command'],
      } as Record<string, confValue>),
    } as Record<string, confValue>),
  );
  return {
    ssh,
    server,
    command: opts.command === undefined || typeof opts.command !== 'string' ? config.command : opts.command,
    forceSSH: opts['force-ssh'] === undefined ? config.forceSSH : ensureBoolean(opts['force-ssh'] as confValue),
    ssl: ssl.key === undefined || ssl.cert === undefined ? undefined : (ssl as SSL),
    logLevel: parseLogLevel(config.logLevel, opts['log-level']),
  };
}
