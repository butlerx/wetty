import { isDev } from './environment.js';
import type { Authentication, SSH, Server } from './types.js';

export const sshDefault: SSH = {
  user: process.env.SSHUSER ?? '',
  host: process.env.SSHHOST ?? 'localhost',
  auth: process.env.SSHAUTH ?? 'password',
  pass: process.env.SSHPASS ?? undefined,
  key: process.env.SSHKEY ?? undefined,
  port: parseInt(process.env.SSHPORT ?? '22', 10),
  knownHosts: process.env.KNOWNHOSTS,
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

/**
 * Resolve a number from an environment variable, leaving its limits to the server
 *
 * Only a missing or blank value falls back: anything else is passed on, as `NaN`
 * when it isn't a number, so that the server refuses it when it starts
 *
 * @param value - raw value to parse
 * @param fallback - value to use when `value` is missing or blank
 * @returns the number as written
 *
 */
export const numberOr = (value: string | undefined, fallback: number): number =>
  value === undefined || value.trim() === '' ? fallback : Number(value);

/**
 * Resolve the port to listen on from an environment variable
 *
 * Only a missing variable falls back. `NaN` stands for anything that isn't a
 * number, blank included, so that the server refuses it when it starts
 *
 * @param value - raw value to parse
 * @param fallback - port to use when `value` is missing
 * @returns the number as written
 *
 */
export const portOr = (value: string | undefined, fallback: number): number =>
  value?.trim() === '' ? NaN : Number(value ?? fallback);

export const defaultPingInterval = positiveIntOr(process.env.PINGINTERVAL, 3000);
export const defaultPingTimeout = positiveIntOr(process.env.PINGTIMEOUT, 7000);

export const serverDefault: Server = {
  base: process.env.BASE ?? '/',
  port: portOr(process.env.PORT, 3000),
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
  backend: (process.env.BACKEND ?? 'auto') as Server['backend'],
  rex: {
    ownershipFile: process.env.REXOWNERSHIPFILE,
    shell: process.env.REXSHELL,
  },
  auth: {
    mode: process.env.AUTHMODE as Authentication['mode'],
    trustedProxies: (process.env.TRUSTEDPROXIES ?? '')
      .split(',')
      .map((peer) => peer.trim())
      .filter(Boolean),
    header: process.env.AUTHHEADER,
    sessionTimeout: numberOr(process.env.AUTHSESSIONTIMEOUT, 3600),
    allowSharedCommand: process.env.ALLOWSHAREDCOMMAND === 'true',
  },
};

export const forceSSHDefault = process.env.FORCESSH === 'true';
export const defaultCommand = process.env.COMMAND ?? 'login';
export const defaultLogLevel = isDev ? 'debug' : 'http';
