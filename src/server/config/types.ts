import type winston from 'winston';

export interface SSH {
  [s: string]: string | number | boolean | undefined;
  user: string;
  host: string;
  auth: string;
  port: number;
  knownHosts: string;
  allowRemoteHosts: boolean;
  allowRemoteCommand: boolean;
  pass?: string;
  key?: string;
  config?: string;
}

export interface SSL {
  key: string;
  cert: string;
}

export interface SSLBuffer {
  key?: Buffer;
  cert?: Buffer;
}

export interface Authentication {
  mode?: 'pam' | 'proxy' | 'disabled';
  pamService?: string;
  trustedProxies?: string[];
  /** Absolute browser-visit lifetime, in seconds. */
  sessionTimeout?: number;
  allowInsecure?: boolean;
}

export interface Rex {
  /** Legacy single socket. Not a substitute for account-isolated userSockets. */
  socket?: string;
  ownershipFile?: string;
  userSockets?: Record<string, string>;
}

export interface Server {
  port: number;
  host: string;
  socket: string | boolean;
  title: string;
  base: string;
  allowIframe: boolean;
  /** Origins allowed to embed WeTTY in an iframe, besides its own. */
  frameAncestors?: string[];
  pingInterval?: number;
  pingTimeout?: number;
  /** `auto`, `websocket` or `sse`. */
  transport?: string;
  allowedOrigins?: string[];
  allowMissingOrigin?: boolean;
  /** Explicit terminal backend; omission retains legacy PTY/SSH selection. */
  backend?: 'pty' | 'ssh' | 'rex';
  rex?: Rex;
  /** Browser authentication settings, independent of backend credentials. */
  auth?: Authentication;
}

export interface Config {
  ssh: SSH;
  server: Server;
  forceSSH: boolean;
  command: string;
  logLevel: typeof winston.level;
  ssl?: SSL;
}
