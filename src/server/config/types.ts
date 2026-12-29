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

export interface Server {
  [s: string]: string | number | boolean | string[] | Record<string, string> | undefined;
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
  rexSocket?: string;
  rexOwnershipFile?: string;
  /** Map canonical OS usernames to account-isolated local Rex sockets. */
  rexUserSockets?: Record<string, string>;
  /** PAM is required by default. Proxy and disabled are explicit alternatives. */
  authMode?: 'pam' | 'proxy' | 'disabled';
  pamService?: string;
  trustedProxies?: string[];
  authSessionTimeout?: number;
  allowInsecureAuth?: boolean;
}

export interface Config {
  ssh: SSH;
  server: Server;
  forceSSH: boolean;
  command: string;
  logLevel: typeof winston.level;
  ssl?: SSL;
}
