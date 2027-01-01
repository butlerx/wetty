import 'mocha';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { open } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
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
    expect(result.stderr).to.include('Configure at least one allowed origin');
    expect(result.stdout).not.to.include('Server started');
  });

  it('reports invalid origins without starting a listener', () => {
    const result = runCli(['--host', '127.0.0.1', '--port', '0', '--allowed-origin', 'https://terminal.example/path']);
    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(1);
    expect(result.stderr).to.include('Invalid allowed origin');
    expect(result.stdout).not.to.include('Server started');
  });

  for (const port of ['abc', '-1', '3000.5', '65536']) {
    it(`refuses --port ${port} rather than choosing another port`, () => {
      const result = runCli(['--host', '127.0.0.1', `--port=${port}`, '--allowed-origin', 'http://localhost:3000']);
      expect(result.error).to.equal(undefined);
      expect(result.status).to.equal(2);
      expect(result.stderr).to.include('--port <PORT>');
    });
  }

  for (const port of ['', '3000abc', '3000.5']) {
    it(`refuses PORT=${JSON.stringify(port)} rather than choosing another port`, () => {
      const result = runCli(['--host', '127.0.0.1', '--allowed-origin', 'http://localhost:3000'], { PORT: port });
      expect(result.error).to.equal(undefined);
      expect(result.status).to.equal(1);
      expect(result.stderr).to.include('is not a port number: use 0 to 65535');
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
      expect(result.stderr).to.include('is not a header name');
    });
  }

  for (const signal of ['SIGINT', 'SIGTERM'] as const) {
    it(`shuts down gracefully on one ${signal}`, async () => {
      const directory = mkdtempSync(join(tmpdir(), 'wetty-cli-'));
      const socket = join(directory, 'wetty.sock');
      const child = spawn(
        process.execPath,
        ['--import', 'tsx', 'src/main.ts', '--socket', socket, '--allowed-origin', 'http://localhost:3000'],
        { stdio: ['ignore', 'pipe', 'inherit'] },
      );
      try {
        const exited = once(child, 'exit');
        for await (const line of createInterface(child.stdout)) {
          if (line.includes('server started')) child.kill(signal);
        }
        expect(await exited).to.deep.equal([0, null]);
        expect(existsSync(socket)).to.equal(false);
      } finally {
        child.kill('SIGKILL');
        rmSync(directory, { recursive: true, force: true });
      }
    }).timeout(10_000);
  }

  it('stops on a signal while it is still starting', async () => {
    const directory = mkdtempSync(join(tmpdir(), 'wetty-cli-'));
    const conf = join(directory, 'conf');
    spawnSync('mkfifo', [conf]);
    const child = spawn(process.execPath, ['--import', 'tsx', 'src/main.ts', '--conf', conf], { stdio: 'inherit' });
    try {
      const exited = once(child, 'exit');
      // Opens once wetty is reading its config file, which never ends.
      const writer = await open(conf, 'w');
      child.kill('SIGTERM');
      expect(await exited).to.deep.equal([0, null]);
      await writer.close();
    } finally {
      child.kill('SIGKILL');
      rmSync(directory, { recursive: true, force: true });
    }
  }).timeout(10_000);

  it('prints help without requiring an origin', () => {
    const result = runCli(['--help']);
    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
    expect(result.stdout).to.include('--allowed-origin');
  });

  it('warns about an unknown flag and carries on', () => {
    const result = runCli(['--port', '0', '--ssh-hst', 'typo']);
    expect(result.stdout).to.include("ignoring an argument wetty doesn't have").and.to.include('--ssh-host');
    expect(result.stderr).to.include('Configure at least one allowed origin');
  });

  it('reports the package version', () => {
    const { version } = JSON.parse(readFileSync('package.json', 'utf8')) as { version: string };
    expect(runCli(['--version']).stdout).to.equal(`wetty ${version}\n`);
  });
});
