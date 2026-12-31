import 'mocha';
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { expect } from 'chai';
import type { Config, Server, SSH, SSL } from './server.js';

interface PublicTypes {
  config: Config;
  server: Server;
  ssh: SSH;
  ssl: SSL;
}

function acceptsPublicTypes(_types: PublicTypes): void {}

function inspectPublicFacade() {
  const facadeModule = pathToFileURL(resolve('src/server.ts')).href;
  const loggerModule = pathToFileURL(resolve('src/server/observability/logger.ts')).href;
  return spawnSync(
    process.execPath,
    [
      '--import',
      'tsx',
      '--input-type=module',
      '--eval',
      `
        const facade = await import(${JSON.stringify(facadeModule)});
        const { logger } = await import(${JSON.stringify(loggerModule)});
        console.log(JSON.stringify({
          exports: Object.keys(facade).sort(),
          loggerIdentity: facade.getLogger() === logger(),
        }));
      `,
    ],
    { encoding: 'utf8', timeout: 5000 },
  );
}

/** Starts and stops a server for each, and lists the ones that failed. */
function failedStarts(servers: Record<string, unknown>) {
  const facadeModule = pathToFileURL(resolve('src/server.ts')).href;
  return spawnSync(
    process.execPath,
    [
      '--import',
      'tsx',
      '--input-type=module',
      '--eval',
      `
        const { start } = await import(${JSON.stringify(facadeModule)});
        const base = { base: '/', port: 0, host: '127.0.0.1', allowedOrigins: ['http://localhost:3000'] };
        const servers = ${JSON.stringify(servers)};
        for (const [name, options] of Object.entries(servers)) {
          for (const key of Object.keys(options)) if (options[key] === 'undefined') options[key] = undefined;
          try {
            const server = await start({}, { ...base, ...options }, 'true');
            server.close();
            await server.wait();
          } catch (err) {
            console.error(name + ': ' + err.message);
          }
        }
      `,
    ],
    { encoding: 'utf8', timeout: 10_000 },
  );
}

describe('public server facade', () => {
  it('starts with sections left undefined or null, a boolean socket or a huge heartbeat', () => {
    const result = failedStarts({
      undefined: { auth: 'undefined', rex: 'undefined', socket: 'undefined' },
      null: { auth: null, rex: null },
      'socket: true': { socket: true },
      'socket: false': { socket: false },
      heartbeat: { pingInterval: 1e30, pingTimeout: 1e15 },
    });

    expect(result.error).to.equal(undefined);
    expect(result.stderr).to.equal('');
    expect(result.status).to.equal(0);
  }).timeout(15_000);

  it('preserves the runtime exports and getLogger behavior', () => {
    const result = inspectPublicFacade();

    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
    expect(JSON.parse(result.stdout) as unknown).to.deep.equal({
      exports: ['getLogger', 'start'],
      loggerIdentity: true,
    });
  });

  it('preserves the public type exports at compile time', () => {
    expect(acceptsPublicTypes).to.be.a('function');
  });
});
