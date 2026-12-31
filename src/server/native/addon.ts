/**
 * Loads the Rust server, the native addon built from `crates/server`.
 */
import { existsSync } from 'node:fs';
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
  knownHosts?: string;
  allowRemoteHosts: boolean;
  allowRemoteCommand: boolean;
  pass?: string;
  key?: string;
  config?: string;
}

export interface NativeAuthOptions {
  mode?: string;
  trustedProxies?: string[];
  header?: string;
  users?: Record<string, string>;
  sessionTimeout?: number;
  allowSharedCommand?: boolean;
}

export interface NativeRexOptions {
  ownershipFile?: string;
  shell?: string;
  userSockets?: { username: string; socket: string }[];
}

/** Server options, as the addon takes them. */
export interface NativeServerOptions {
  base: string;
  port: number;
  host: string;
  socket?: string;
  title: string;
  allowIframe: boolean;
  frameAncestors: string[];
  pingInterval?: number;
  pingTimeout?: number;
  transport?: string;
  allowedOrigins: string[];
  allowMissingOrigin: boolean;
  backend: string;
  rex?: NativeRexOptions;
  auth?: NativeAuthOptions;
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

/** Whether this Node.js links against musl rather than glibc. */
function isMusl(): boolean {
  const report = process.report.getReport() as { header?: { glibcVersionRuntime?: string } };
  return report.header?.glibcVersionRuntime === undefined;
}

/** The npm package holding the prebuilt addon for this platform. */
export function platformPackage(
  platform: string = process.platform,
  arch: string = process.arch,
  musl = isMusl,
): string {
  if (platform !== 'linux') return `@wettyoss/wetty-${platform}-${arch}`;
  const libc = musl() ? 'musl' : 'gnu';
  return `@wettyoss/wetty-linux-${arch}-${libc}${arch === 'arm' ? 'eabihf' : ''}`;
}

let addon: Addon | undefined;

/**
 * The addon, loaded on first use so importing the API needs no native code.
 *
 * A locally built addon (a source checkout or the container image) wins over the
 * prebuilt one npm installed for this platform.
 */
export function loadAddon(): Addon {
  if (addon !== undefined) return addon;
  const require = createRequire(import.meta.url);
  const local = resolve(buildDir, 'wetty_server.node');
  if (existsSync(local)) {
    // eslint-disable-next-line import-x/no-dynamic-require -- the addon's path depends on the platform
    addon = require(local) as Addon;
    return addon;
  }
  const name = platformPackage();
  try {
    // eslint-disable-next-line import-x/no-dynamic-require -- the addon's path depends on the platform
    addon = require(name) as Addon;
  } catch (cause) {
    throw new Error(
      `WeTTY has no server for ${process.platform}-${process.arch}: install ${name}, or build from source with mise run build`,
      { cause },
    );
  }
  return addon;
}
