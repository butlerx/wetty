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
        const undefine = (options) => {
          for (const [key, value] of Object.entries(options)) {
            if (value === 'undefined') options[key] = undefined;
            else if (value && typeof value === 'object') undefine(value);
          }
        };
        undefine(servers);
        for (const [name, options] of Object.entries(servers)) {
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
      'undefined users': { auth: { users: 'undefined' } },
      null: { auth: null, rex: null },
      'socket: true': { socket: true },
      'socket: false': { socket: false },
      heartbeat: { pingInterval: 1e30, pingTimeout: 1e15 },
    });

    expect(result.error).to.equal(undefined);
    expect(result.stderr).to.equal('');
    expect(result.status).to.equal(0);
  }).timeout(15_000);

  it('refuses ssl without both files, and reads options that are getters', () => {
    const facadeModule = pathToFileURL(resolve('src/server.ts')).href;
    const result = spawnSync(
      process.execPath,
      [
        '--import',
        'tsx',
        '--input-type=module',
        '--eval',
        `
          const { start } = await import(${JSON.stringify(facadeModule)});
          const getters = (fields) => {
            const shape = class {};
            for (const [name, value] of Object.entries(fields)) {
              Object.defineProperty(shape.prototype, name, { get: () => value });
            }
            return new shape();
          };
          const base = { base: '/', port: 0, host: '127.0.0.1', allowedOrigins: ['http://localhost:3000'] };
          const cases = [
            [{}, base, {}],
            [{}, base, { key: undefined, cert: undefined }],
            [{}, base, { key: 'key.pem' }],
            [{}, base, getters({ key: '/getter/key', cert: '/getter/cert' })],
            [{}, getters({ ...base, port: 1.5 })],
            [{}, { ...base, auth: getters({ mode: 'getter-mode' }) }],
            [getters({ port: 1.5 }), base],
            [{}, { ...base, auth: { users: null } }],
          ];
          for (const [ssh, server, ssl] of cases) {
            await start(ssh, server, 'true', false, ssl).then(
              () => console.error('started'),
              (err) => console.error(err.message),
            );
          }
          process.exit();
        `,
      ],
      { encoding: 'utf8', timeout: 10_000 },
    );

    expect(result.error).to.equal(undefined);
    const refusals = result.stderr.trim().split('\n');
    expect(refusals, result.stderr).to.have.length(8);
    const both = 'both a key and a certificate';
    const reasons = [both, both, both, '/getter/', 'port', 'getter-mode', 'port', 'sign-in is turned off'];
    for (const [index, reason] of reasons.entries()) {
      expect(refusals[index]).not.to.equal('started');
      expect(refusals[index]?.toLowerCase(), `case ${String(index)}`).to.include(reason);
    }
  }).timeout(15_000);

  it("takes defaults from a worker thread's own environment", () => {
    const facadeModule = pathToFileURL(resolve('build/server.js')).href;
    const result = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '--eval',
        `
          import { Worker } from 'node:worker_threads';
          const code = \`
            import(${JSON.stringify(facadeModule)})
              .then(({ start }) => start())
              .then(() => console.error('started'), (err) => console.error(err.message))
              .then(() => process.exit());
          \`;
          new Worker(code, { eval: true, env: { PORT: 'from-the-worker' } });
        `,
      ],
      {
        encoding: 'utf8',
        timeout: 10_000,
        env: { ...process.env, PORT: '0', ALLOWEDORIGINS: 'http://localhost:3000' },
      },
    );

    expect(result.error).to.equal(undefined);
    expect(result.stderr).to.include('is not a port number');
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
