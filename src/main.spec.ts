import 'mocha';
import { spawnSync } from 'child_process';
import { expect } from 'chai';

const runCli = (args: string[], env: NodeJS.ProcessEnv = {}) =>
  spawnSync(process.execPath, ['--import', 'tsx', 'src/main.ts', ...args], {
    encoding: 'utf8',
    timeout: 5000,
    env: {
      ...process.env,
      ALLOWEDORIGINS: '',
      ALLOWMISSINGORIGIN: 'false',
      ...env,
    },
  });

describe('CLI origin configuration', () => {
  it('fails with an actionable error when no origin can be inferred', () => {
    const result = runCli(['--host', '127.0.0.1', '--port', '0']);
    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(1);
    expect(result.stdout).to.include('Configure at least one allowed origin');
    expect(result.stdout).not.to.include('Server started');
  });

  it('reports invalid origins without starting a listener', () => {
    const result = runCli(['--host', '127.0.0.1', '--port', '0', '--allowed-origin', 'https://terminal.example/path']);
    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(1);
    expect(result.stdout).to.include('Invalid allowed origin');
    expect(result.stdout).not.to.include('Server started');
  });

  for (const port of ['abc', '-1', '3000.5', '65536']) {
    it(`refuses --port ${port} rather than choosing another port`, () => {
      const result = runCli(['--host', '127.0.0.1', `--port=${port}`, '--allowed-origin', 'http://localhost:3000']);
      expect(result.error).to.equal(undefined);
      expect(result.status).to.equal(1);
      expect(result.stdout).to.include('is not a port number: use 0 to 65535');
    });
  }

  for (const port of ['', '3000abc', '3000.5']) {
    it(`refuses PORT=${JSON.stringify(port)} rather than choosing another port`, () => {
      const result = runCli(['--host', '127.0.0.1', '--allowed-origin', 'http://localhost:3000'], { PORT: port });
      expect(result.error).to.equal(undefined);
      expect(result.status).to.equal(1);
      expect(result.stdout).to.include('is not a port number: use 0 to 65535');
    });
  }

  for (const [name, args, env] of [
    ['--auth-header=', ['--auth-header='], {}],
    ['AUTHHEADER=""', [], { AUTHHEADER: '' }],
  ] as const) {
    it(`refuses ${name} rather than trusting Remote-User`, () => {
      const result = runCli(['--port', '0', '--allowed-origin', 'http://localhost:3000', ...args], env);
      expect(result.error).to.equal(undefined);
      expect(result.status).to.equal(1);
      expect(result.stdout).to.include('is not a header name');
    });
  }

  it('prints help without requiring an origin', () => {
    const result = runCli(['--help']);
    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
    expect(result.stdout).to.include('--allowed-origin');
  });
});
