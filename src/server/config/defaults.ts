import { homedir } from 'node:os';
import { join } from 'node:path';

import { isDev } from './environment.js';
import type { Authentication, SSH, Server } from './types.js';

export const sshDefault: SSH = {
  user: process.env.SSHUSER ?? '',
  host: process.env.SSHHOST ?? 'localhost',
  auth: process.env.SSHAUTH ?? 'password',
  pass: process.env.SSHPASS ?? undefined,
  key: process.env.SSHKEY ?? undefined,
  port: parseInt(process.env.SSHPORT ?? '22', 10),
  knownHosts: process.env.KNOWNHOSTS ?? join(homedir(), '.ssh', 'known_hosts'),
  allowRemoteHosts: false,
  allowRemoteCommand: false,
  config: process.env.SSHCONFIG ?? undefined,
};

/**
 * Resolve a positive integer from an environment variable or config value
 *
 * Falls back when the value is missing, empty, non numeric or out of range, so
 * a mistyped `PINGINTERVAL=` can never reach the server as `NaN`
 *
 * @param value - raw value to parse
 * @param fallback - value to use when `value` is unusable
 * @returns a positive integer
 *
 */
export const positiveIntOr = (value: string | number | undefined, fallback: number): number => {
  const parsed = typeof value === 'string' ? parseInt(value, 10) : value;
  return parsed !== undefined && Number.isFinite(parsed) && parsed > 0 ? parsed : fallback;
};

export const defaultPingInterval = positiveIntOr(process.env.PINGINTERVAL, 3000);
export const defaultPingTimeout = positiveIntOr(process.env.PINGTIMEOUT, 7000);

export const serverDefault: Server = {
  base: process.env.BASE ?? '/',
  port: parseInt(process.env.PORT ?? '3000', 10),
  host: '0.0.0.0',
  socket: false,
  title: process.env.TITLE ?? 'WeTTY - The Web Terminal Emulator',
  allowIframe: process.env.ALLOWIFRAME === 'true',
  frameAncestors: (process.env.FRAMEANCESTORS ?? '')
    .split(',')
    .map((origin) => origin.trim())
    .filter(Boolean),
  pingInterval: defaultPingInterval,
  pingTimeout: defaultPingTimeout,
  transport: process.env.TRANSPORT ?? 'auto',
  allowedOrigins: (process.env.ALLOWEDORIGINS ?? '')
    .split(',')
    .map((origin) => origin.trim())
    .filter(Boolean),
  allowMissingOrigin: process.env.ALLOWMISSINGORIGIN === 'true',
  backend: process.env.BACKEND as Server['backend'],
  rex: {
    socket: process.env.REXSOCKET,
    ownershipFile: process.env.REXOWNERSHIPFILE,
  },
  auth: {
    mode: (process.env.AUTHMODE ?? 'pam') as Authentication['mode'],
    pamService: process.env.PAMSERVICE ?? 'wetty',
    trustedProxies: (process.env.TRUSTEDPROXIES ?? '')
      .split(',')
      .map((peer) => peer.trim())
      .filter(Boolean),
    sessionTimeout: positiveIntOr(process.env.AUTHSESSIONTIMEOUT, 3600),
    allowInsecure: process.env.ALLOWINSECUREAUTH === 'true',
  },
};

export const forceSSHDefault = process.env.FORCESSH === 'true';
export const defaultCommand = process.env.COMMAND ?? 'login';
export const defaultLogLevel = isDev ? 'debug' : 'http';
