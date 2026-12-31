#!/usr/bin/env node

/**
 * The `wetty` command. Its flags, config file and environment variables are
 * read in Rust (`crates/cli`), which the standalone program
 * shares; this only loads the addon and passes the arguments on.
 * @module WeTTy
 */
import { createRequire } from 'node:module';
import { buildDir, loadAddon } from './server/native/addon.js';

const { version } = createRequire(import.meta.url)('../package.json') as { version: string };

try {
  const addon = loadAddon();
  // The addon handles these signals. Node's own handler raises them again, which
  // the addon would take for a second signal and stop without closing terminals;
  // having a listener replaces that handler. Until here, Node's handler stops us.
  for (const signal of ['SIGINT', 'SIGTERM'] as const) process.on(signal, () => undefined);
  process.exitCode = await addon.cli(process.argv.slice(2), version, buildDir);
} catch (err: unknown) {
  process.stderr.write(`wetty: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exitCode = 1;
}
