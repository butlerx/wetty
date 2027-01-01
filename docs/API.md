## WeTTY

Create WeTTY server

- [WeTTy](#module_WeTTy)
  - [start](#module_WeTTy..start) ⇒ `Promise<ServerHandle>`
  - [ServerHandle](#serverhandle)

### WeTTy.start ⇒ `Promise<ServerHandle>`

Starts WeTTY Server

**Kind**: inner property of [`WeTTy`](#module_WeTTy) **Returns**: `Promise<ServerHandle>` - resolves once the server is
listening; rejects if the configuration is invalid or the address can't be bound

An argument you leave out comes from the environment as a whole: without `ssh`, `SSHHOST` and the rest apply, and
without `serverConf`, `ALLOWEDORIGINS`, `AUTHMODE` and the rest. One you give is used as it is: a field it leaves out
has its default, whatever the environment says. `ssl` never comes from the environment.

| Param                       | Type       | Default                               | Description                                                                                                            |
| :-------------------------- | ---------- | ------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| [ssh]                       | `Object`   |                                       | SSH settings                                                                                                           |
| [ssh.user]                  | `string`   | `"''"`                                | default user for ssh                                                                                                   |
| [ssh.host]                  | `string`   | `"localhost"`                         | machine to ssh too                                                                                                     |
| [ssh.auth]                  | `string`   | `"password"`                          | authtype to use                                                                                                        |
| [ssh.port]                  | `number`   | `22`                                  | port to connect to over ssh                                                                                            |
| [ssh.pass]                  | `string`   |                                       | Optional param of a password to use for ssh                                                                            |
| [ssh.key]                   | `string`   |                                       | path to an optional client private key (connection will be password-less and insecure!)                                |
| [ssh.config]                | `string`   |                                       | Specifies an alternative ssh configuration file. For further details see "-F" option in ssh(1)                         |
| [ssh.knownHosts]            | `string`   |                                       | only connect to the hosts in this file; unset remembers each host's first key in `~/.ssh/known_hosts`                  |
| [ssh.allowRemoteHosts]      | `boolean`  | `false`                               | Allow using the host and port params in a url as ssh destination                                                       |
| [ssh.allowRemoteCommand]    | `boolean`  | `false`                               | Allow using the command and path params in a url as command and working directory on ssh host                          |
| [serverConf]                | `Object`   |                                       | Server settings                                                                                                        |
| [serverConf.base]           | `string`   | `'/'`                                 | URL base to serve resources from                                                                                       |
| [serverConf.port]           | `number`   | `3000`                                | Port to run server on                                                                                                  |
| [serverConf.host]           | `string`   | `'0.0.0.0'`                           | Host address for server                                                                                                |
| [serverConf.socket]         | `string`   | `false`                               | Unix socket path to listen on (mutually exclusive with host/port)                                                      |
| [serverConf.title]          | `string`   | `'WeTTY - The Web Terminal Emulator'` | Title of the server                                                                                                    |
| [serverConf.allowIframe]    | `boolean`  | `false`                               | Allow any site to embed WeTTY in an iframe                                                                             |
| [serverConf.frameAncestors] | `string[]` | `[]`                                  | Origins allowed to embed WeTTY in an iframe, besides its own                                                           |
| [serverConf.pingInterval]   | `number`   | `3000`                                | Milliseconds between heartbeat pings                                                                                   |
| [serverConf.pingTimeout]    | `number`   | `7000`                                | Milliseconds to wait for a heartbeat pong before dropping the connection                                               |
| [serverConf.transport]      | `string`   | `'auto'`                              | `auto` (WebSocket, falling back to server-sent events), `websocket` or `sse`                                           |
| [serverConf.allowedOrigins] | `string[]` | this machine on `port`                | Trusted HTTP(S) browser origins allowed to open a terminal; never derived from request headers                         |
| [command]                   | `string`   | `"'login'"`                           | The command to execute. If running as root and no host specified this will be login if a host is specified will be ssh |
| [forcessh]                  | `boolean`  | `false`                               | Connecting through ssh even if running as root                                                                         |
| [ssl]                       | `Object`   |                                       | SSL settings                                                                                                           |
| [ssl.key]                   | `string`   |                                       | Path to ssl key                                                                                                        |
| [ssl.cert]                  | `string`   |                                       | Path to ssl cert                                                                                                       |

`serverConf.allowedOrigins` lists complete browser origins, for example `['https://terminal.example.com']`. Include the
scheme and port (if nondefault), but not the base path, credentials, query or fragment. Startup fails for an invalid
origin. Left empty, it trusts only `localhost`, `127.0.0.1` and `[::1]` on `port` (`https` with `ssl`), so only browsers
on the same machine can connect; listening on a Unix socket or port `0` needs an explicit list. The listen address and
request `Host` are never trusted.

`serverConf.socket` and `ssl` can't be combined: terminate TLS in a proxy when listening on a Unix socket.

### ServerHandle

| Method    | Returns         | Description                                                                  |
| --------- | --------------- | ---------------------------------------------------------------------------- |
| `close()` | `void`          | Starts a graceful shutdown: open terminals are closed and the listener stops |
| `wait()`  | `Promise<void>` | Resolves once the server has stopped; rejects if it failed while serving     |

WeTTY 4 resolved to a `socket.io` `Server`. The server is now written in Rust and speaks plain WebSockets and
server-sent events, so there is no `socket.io` instance to return.
