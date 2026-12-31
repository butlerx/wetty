import 'mocha';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { expect } from 'chai';
import { ESLint } from 'eslint';
import { JSDOM } from 'jsdom';
import { compile } from 'sass';
import { compileAsync } from 'sass-embedded';
import { platformPackage } from './server/native/addon.js';

const buildModule = pathToFileURL(resolve('build.js')).href;
const clientOutput = resolve('build/client');

function runBuild() {
  return spawnSync(process.execPath, ['build.js'], {
    encoding: 'utf8',
    timeout: 60_000,
  });
}

function assertTerminalStyles(css: string): void {
  const dom = new JSDOM(`<!doctype html>
    <div id="terminal"><div class="xterm"><div class="xterm-viewport"></div></div></div>
    <div id="options"></div>`);
  try {
    const { document } = dom.window;
    const stylesheet = document.createElement('style');
    stylesheet.textContent = css;
    document.head.append(stylesheet);
    // Without this WeTTY's own controls and panels stay hidden.
    document.body.dataset.authenticated = 'true';
    const terminal = document.querySelector('#terminal');
    const viewport = document.querySelector('.xterm-viewport');
    const options = document.querySelector('#options');
    if (terminal === null || viewport === null || options === null) {
      throw new Error('Terminal stylesheet fixture is incomplete');
    }

    expect(dom.window.getComputedStyle(terminal).height).to.equal('100%');
    expect(dom.window.getComputedStyle(viewport).overflowY).to.equal('hidden');
    expect(dom.window.getComputedStyle(options).display).to.equal('none');
    options.classList.add('opened');
    expect(dom.window.getComputedStyle(options).display).to.equal('grid');
    options.classList.remove('opened');
    expect(dom.window.getComputedStyle(options).display).to.equal('none');
  } finally {
    dom.window.close();
  }
}

function waitForWatchReady(child: ReturnType<typeof spawn>): Promise<void> {
  return new Promise((resolveReady, reject) => {
    let output = '';
    const timeout = setTimeout(() => {
      reject(new Error(`Watch build did not become ready:\n${output}`));
    }, 30_000);
    function inspect(chunk: Buffer): void {
      output += chunk.toString();
      if (output.includes('build finished') && output.includes('Watching for file changes')) {
        clearTimeout(timeout);
        resolveReady();
      }
    }
    child.stdout?.on('data', inspect);
    child.stderr?.on('data', inspect);
    child.once('error', reject);
    child.once('exit', (code, signal) => {
      clearTimeout(timeout);
      reject(new Error(`Watch build exited before ready: ${String(code)} ${String(signal)}`));
    });
  });
}

function runCommand(body: string) {
  return spawnSync(
    process.execPath,
    ['--input-type=module', '--eval', `import { cmd } from ${JSON.stringify(buildModule)}; ${body}`],
    {
      encoding: 'utf8',
      timeout: 5000,
    },
  );
}

describe('compiled terminal stylesheet', () => {
  // Exercise both dependencies: the production build uses the embedded compiler.
  for (const [name, compileStylesheet] of [
    ['direct Sass', compile],
    ['embedded Sass', compileAsync],
  ] as const) {
    for (const style of ['expanded', 'compressed'] as const) {
      it(`preserves terminal and options behavior with ${name} in ${style} mode`, async () => {
        const { css } = await compileStylesheet(resolve('src/assets/scss/styles.scss'), {
          loadPaths: [resolve('node_modules')],
          style,
        });
        assertTerminalStyles(css);
      });
    }
  }
});

describe('build process execution', () => {
  it('resolves when the child process exits successfully', () => {
    const result = runCommand(`
      const done = cmd(process.execPath, ['-e', 'process.exit(0)']);
      await done;
      process.exit(0);
    `);

    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
  });

  it('rejects when the child process exits unsuccessfully', () => {
    const result = runCommand(`
      const done = cmd(process.execPath, ['-e', 'process.exit(7)']);
      try {
        await done;
        process.exit(9);
      } catch (error) {
        console.error(error.message);
        process.exit(0);
      }
    `);

    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
    expect(result.stderr).to.include('exit code 7');
  });

  it('rejects when the child process cannot start', () => {
    const result = runCommand(`
      const done = cmd('wetty-missing-executable');
      try {
        await done;
        process.exit(9);
      } catch (error) {
        console.error(error.code);
        process.exit(0);
      }
    `);

    expect(result.error).to.equal(undefined);
    expect(result.status).to.equal(0);
    expect(result.stderr).to.include('ENOENT');
  });

  it('preserves browser assets and terminal styles across clean builds', () => {
    mkdirSync(clientOutput, { recursive: true });
    writeFileSync(resolve(clientOutput, 'stale.js'), 'stale');
    const expectedInventory = [
      'dev.js',
      'dev.js.map',
      'favicon-alert.svg',
      'favicon.svg',
      'manifest.json',
      'wetty.css',
      'wetty.css.map',
      'wetty.js',
      'wetty.js.map',
      'wetty.svg',
    ];

    const firstResult = runBuild();
    expect(firstResult.error).to.equal(undefined);
    expect(firstResult.status, `${firstResult.stdout}\n${firstResult.stderr}`).to.equal(0);
    expect(readdirSync(clientOutput).sort()).to.deep.equal(expectedInventory);
    assertTerminalStyles(readFileSync(resolve('build/client/wetty.css'), 'utf8'));

    const secondResult = runBuild();
    expect(secondResult.error).to.equal(undefined);
    expect(secondResult.status, `${secondResult.stdout}\n${secondResult.stderr}`).to.equal(0);
    expect(readdirSync(clientOutput).sort()).to.deep.equal(expectedInventory);
    assertTerminalStyles(readFileSync(resolve('build/client/wetty.css'), 'utf8'));
    expect(existsSync(resolve('build/server.js'))).to.equal(true);
  }).timeout(120_000);

  it('packs a consumable public API, CLI, and browser assets', () => {
    const directory = mkdtempSync(resolve('.wetty-package-'));
    try {
      const packed = spawnSync('pnpm', ['pack', '--pack-destination', directory], {
        encoding: 'utf8',
        timeout: 60_000,
      });
      expect(packed.error).to.equal(undefined);
      expect(packed.status, `${packed.stdout}\n${packed.stderr}`).to.equal(0);
      const archive = readdirSync(directory).find((file) => file.endsWith('.tgz'));
      if (archive === undefined) {
        throw new Error('Package archive was not made');
      }
      const extracted = spawnSync('tar', ['-xzf', resolve(directory, archive), '-C', directory], {
        encoding: 'utf8',
        timeout: 30_000,
      });
      expect(extracted.status, extracted.stderr).to.equal(0);
      const packageRoot = resolve(directory, 'package');
      const api = spawnSync(
        process.execPath,
        [
          '--input-type=module',
          '--eval',
          `const api = await import(${JSON.stringify(
            pathToFileURL(resolve(packageRoot, 'build/server.js')).href,
          )}); console.log(Object.keys(api).sort().join(','));`,
        ],
        { encoding: 'utf8', timeout: 30_000 },
      );
      expect(api.status, api.stderr).to.equal(0);
      expect(api.stdout.trim()).to.equal('getLogger,start');
      // The addon ships in the per-platform packages, not in wetty itself.
      expect(existsSync(resolve(packageRoot, 'build/wetty_server.node'))).to.equal(false);
      const platformRoot = resolve(packageRoot, 'node_modules', platformPackage());
      mkdirSync(platformRoot, { recursive: true });
      writeFileSync(resolve(platformRoot, 'package.json'), '{"main":"wetty_server.node"}');
      copyFileSync(resolve('build/wetty_server.node'), resolve(platformRoot, 'wetty_server.node'));
      const cli = spawnSync(process.execPath, [resolve(packageRoot, 'build/main.js'), '--help'], {
        encoding: 'utf8',
        timeout: 30_000,
      });
      expect(cli.status, cli.stderr).to.equal(0);
      expect(cli.stdout).to.include('--allowed-origin');
      for (const asset of [
        'build/client/wetty.js',
        'build/client/wetty.css',
        'build/client/favicon.svg',
        'build/client/favicon-alert.svg',
        'build/sw.js',
      ]) {
        expect(existsSync(resolve(packageRoot, asset)), asset).to.equal(true);
      }
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  }).timeout(120_000);

  for (const [terminationSignal, expectedCode] of [
    ['SIGTERM', 143],
    ['SIGINT', 130],
  ] as const) {
    it(`shuts down watch subprocesses on ${terminationSignal}`, async () => {
      const child = spawn(process.execPath, ['build.js', '--watch'], {
        stdio: ['ignore', 'pipe', 'pipe'],
      });

      try {
        await waitForWatchReady(child);
        child.kill(terminationSignal);
        const [code, signal] = (await once(child, 'exit')) as [number | null, NodeJS.Signals | null];
        expect(signal).to.equal(null);
        expect(code).to.equal(expectedCode);
      } finally {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill('SIGKILL');
        }
      }
    }).timeout(40_000);
  }

  it('keeps client and service worker sources under ESLint', async () => {
    const eslint = new ESLint();

    expect(await eslint.isPathIgnored('src/client/ui/Settings.tsx')).to.equal(false);
    expect(await eslint.isPathIgnored('src/assets/sw.js')).to.equal(false);
  });
});
