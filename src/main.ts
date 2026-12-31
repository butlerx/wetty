#!/usr/bin/env node

/**
 * Create WeTTY server
 * @module WeTTy
 *
 * This is the cli Interface for wetty.
 */
import { unlinkSync, existsSync, lstatSync } from 'fs';
import { createRequire } from 'module';
import yargs from 'yargs';
import { hideBin } from 'yargs/helpers';
import { loadConfigFile, mergeCliConf } from './server/config/resolve.js';
import { setLevel, logger } from './server/observability/logger.js';
import { start } from './server.js';

const require = createRequire(import.meta.url);
const packageJson = require('../package.json') as {
  name: string;
  version: string;
};

const yargsInstance = yargs(hideBin(process.argv))
  .scriptName(packageJson.name)
  .version(packageJson.version)
  .options('conf', {
    type: 'string',
    description: 'config file to load config from',
  })
  .option('ssl-key', {
    type: 'string',
    description: 'path to SSL key',
  })
  .option('ssl-cert', {
    type: 'string',
    description: 'path to SSL certificate',
  })
  .option('backend', {
    description:
      'terminal backend: a local program, SSH, or a local Rex workspace; auto (the default) runs login when WeTTY is root and the SSH host is localhost, and SSH otherwise',
    choices: ['auto', 'pty', 'ssh', 'rex'] as const,
    type: 'string',
  })
  .option('rex-ownership-file', { type: 'string', description: 'private persistent Rex session ownership file' })
  .option('rex-shell', {
    type: 'string',
    description: "shell that new Rex tabs and panes run, such as /bin/zsh; each account's own by default",
  })
  .option('auth-mode', {
    choices: ['proxy', 'disabled'] as const,
    type: 'string',
    description:
      'who signs visitors in before the terminal opens: an authenticating proxy, or nobody (the default for PTY and SSH, which have their own login)',
  })
  .option('trusted-proxy', {
    type: 'string',
    array: true,
    description: 'actual proxy peer IP permitted to assert identity',
  })
  .option('auth-header', {
    type: 'string',
    description: 'header the proxy names the visitor in, such as Tailscale-User-Login; Remote-User by default',
  })
  .option('auth-session-timeout', { type: 'number', description: 'absolute visit authentication lifetime in seconds' })
  .option('allow-shared-command', {
    type: 'boolean',
    description: "let every signed-in user run a custom PTY --command as WeTTY's own account",
  })
  .option('ssh-host', {
    description: 'ssh server host',
    type: 'string',
  })
  .option('ssh-port', {
    description: 'ssh server port',
    type: 'number',
  })
  .option('ssh-user', {
    description: 'ssh user',
    type: 'string',
  })
  .option('title', {
    description: 'window title',
    type: 'string',
  })
  .option('ssh-auth', {
    description: 'defaults to "password", you can use "publickey,password" instead',
    type: 'string',
  })
  .option('ssh-pass', {
    description: 'ssh password (WeTTY signs in with it, so visitors are not asked for one)',
    type: 'string',
  })
  .option('ssh-key', {
    demand: false,
    description: 'path to an optional client private key (connection will be password-less and insecure!)',
    type: 'string',
  })
  .option('ssh-config', {
    description: 'Specifies an alternative ssh configuration file. For further details see "-F" option in ssh(1)',
    type: 'string',
  })
  .option('force-ssh', {
    description: 'Connecting through ssh even if running as root',
    type: 'boolean',
  })
  .option('known-hosts', {
    description: 'path to known hosts file',
    type: 'string',
  })
  .option('base', {
    alias: 'b',
    description: 'base path to wetty',
    type: 'string',
  })
  .option('port', {
    alias: 'p',
    description: 'wetty listen port',
    type: 'number',
  })
  .option('host', {
    description: 'wetty listen host',
    type: 'string',
  })
  .option('socket', {
    description: 'Make wetty listen on unix socket',
    type: 'string',
  })
  .option('command', {
    alias: 'c',
    description: 'command to run in shell',
    type: 'string',
  })
  .option('allow-iframe', {
    description:
      'Allow any site to embed WeTTY in an iframe. Defaults to same origin only; prefer --frame-ancestor to name the sites',
    type: 'boolean',
  })
  .option('frame-ancestor', {
    description:
      'An origin allowed to embed WeTTY in an iframe, besides its own. Repeat for multiple origins; also accepts FRAMEANCESTORS',
    type: 'string',
    array: true,
  })
  .option('ping-interval', {
    description: 'Milliseconds between heartbeat pings sent to the client',
    type: 'number',
  })
  .option('ping-timeout', {
    description:
      'Milliseconds to wait for a heartbeat pong before considering the connection dead. Raise this on high-latency or lossy links to avoid spurious disconnects',
    type: 'number',
  })
  .option('transport', {
    description:
      'How the browser reaches its terminal: auto tries a WebSocket, then falls back to server-sent events for proxies that block WebSockets. Also accepts the TRANSPORT environment variable',
    type: 'string',
    choices: ['auto', 'websocket', 'sse'],
  })
  .option('allowed-origin', {
    description:
      'Trusted browser origin allowed to open a terminal; without one, only this machine (localhost, 127.0.0.1, [::1] on --port). Repeat for multiple origins; also accepts ALLOWEDORIGINS',
    type: 'string',
    array: true,
  })
  .option('allow-missing-origin', {
    description:
      'Allow terminal connections that have no Origin header (e.g. non-browser clients, CLI tools). Disabled by default. Also accepts the ALLOWMISSINGORIGIN environment variable',
    type: 'boolean',
  })
  .option('allow-remote-hosts', {
    description: 'Allow WeTTY to use the `host` and `port` params in a url as ssh destination',
    type: 'boolean',
  })
  .option('allow-remote-command', {
    description:
      'Allow WeTTY to use the `command` and `path` params in a url as command and working directory on ssh host',
    type: 'boolean',
  })
  .option('log-level', {
    description: 'set log level of wetty server',
    type: 'string',
  })
  .option('help', {
    alias: 'h',
    type: 'boolean',
    description: 'Print help message',
  })
  .conflicts('host', 'socket')
  .conflicts('port', 'socket')
  .boolean('allow_discovery');

const opts = yargsInstance.parseSync();

function cleanup() {
  if (opts.socket) {
    const { socket } = opts;
    if (existsSync(socket) && lstatSync(socket).isSocket()) {
      unlinkSync(socket);
    }
  }
}
function exit() {
  process.exit(1);
}

if (!opts.help) {
  process.on('SIGINT', exit);
  process.on('exit', cleanup);
  void loadConfigFile(opts.conf)
    .then((config) => mergeCliConf(opts, config))
    .then((conf) => {
      setLevel(conf.logLevel);
      return start(conf.ssh, conf.server, conf.command, conf.forceSSH, conf.ssl);
    })
    .then((server) => {
      process.once('SIGTERM', () => {
        server.close();
      });
      return server.wait();
    })
    .catch((err: unknown) => {
      logger().error('error in server', {
        err: err instanceof Error ? err.message : String(err),
      });
      process.exitCode = 1;
    });
} else {
  yargsInstance.showHelp();
  process.exitCode = 0;
}
