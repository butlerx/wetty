/**
 * Loads the Rust server, the native addon built from `crates/server`.
 */
import { createRequire } from 'node:module';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { findUpSync } from 'find-up';

/** SSH options, as the addon takes them. */
export interface NativeSshOptions {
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

/** Server options, as the addon takes them. */
export interface NativeServerOptions {
  base: string;
  port: number;
  host: string;
  socket?: string;
  title: string;
  allowIframe: boolean;
  pingInterval?: number;
  pingTimeout?: number;
  allowedOrigins: string[];
  allowMissingOrigin: boolean;
}

export interface NativeStartOptions {
  ssh: NativeSshOptions;
  server: NativeServerOptions;
  command: string;
  forceSsh: boolean;
  ssl?: { key: string; cert: string };
  logLevel: string;
  buildDir: string;
  development: boolean;
}

/** A running server. */
export interface ServerHandle {
  /** Starts a graceful shutdown. */
  close(): void;
  /** Resolves once the server has stopped; rejects if it failed. */
  wait(): Promise<void>;
}

interface Addon {
  start(options: NativeStartOptions): Promise<ServerHandle>;
}

/** The package's `build` directory: the compiled client and the addon. */
export const buildDir = resolve(
  dirname(findUpSync('package.json', { cwd: dirname(fileURLToPath(import.meta.url)) }) ?? process.cwd()),
  'build',
);

let addon: Addon | undefined;

/** The addon, loaded on first use so importing the API needs no native code. */
export function loadAddon(): Addon {
  addon ??= createRequire(import.meta.url)(resolve(buildDir, 'wetty_server.node')) as Addon;
  return addon;
}
