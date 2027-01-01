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
  for (const signal of ['SIGINT', 'SIGTERM'] as const) {
    process.on(signal, () => {
      addon.signal();
    });
  }
  process.exitCode = await addon.cli(process.argv.slice(2), version, buildDir);
} catch (err: unknown) {
  process.stderr.write(`wetty: ${err instanceof Error ? err.message : String(err)}\n`);
  process.exitCode = 1;
}
