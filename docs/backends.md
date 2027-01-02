# Terminal backends and authentication

Select a terminal backend with `--backend pty`, `--backend ssh`, or `--backend rex`, or set `server.backend` in the
configuration file. The default, `auto`, uses a local PTY when WeTTY runs as root and the SSH host is localhost without
`--force-ssh`, and SSH otherwise. Backend selection is independent of `server.transport` (`auto`, `websocket`, or
`sse`).

## Configuration

Authentication and Rex settings use nested objects:

```json
{
  "server": {
    "socket": "/run/wetty/wetty.sock",
    "backend": "rex",
    "auth": {
      "mode": "proxy",
      "sessionTimeout": 3600
    },
    "rex": {
      "userSockets": {
        "alice": "/run/user/1001/rex/server.sock",
        "bob": "/run/user/1002/rex/server.sock"
      },
      "ownershipFile": "/var/lib/wetty/private/rex-owners.json"
    }
  }
}
```

CLI flags and environment variables map to these nested fields:

| Configuration field              | CLI flag                       | Environment variable               |
| -------------------------------- | ------------------------------ | ---------------------------------- |
| `server.backend`                 | `--backend`                    | `BACKEND`                          |
| `server.auth.mode`               | `--auth-mode`                  | `AUTHMODE`                         |
| `server.auth.sessionTimeout`     | `--auth-session-timeout`       | `AUTHSESSIONTIMEOUT`               |
| `server.auth.allowSharedCommand` | `--allow-shared-command`       | `ALLOWSHAREDCOMMAND`               |
| `server.auth.trustedProxies`     | `--trusted-proxy` (repeatable) | `TRUSTEDPROXIES` (comma-separated) |
| `server.auth.header`             | `--auth-header`                | `AUTHHEADER`                       |
| `server.auth.users`              | Configure in the file          | Configure in the file              |
| `server.rex.ownershipFile`       | `--rex-ownership-file`         | `REXOWNERSHIPFILE`                 |
| `server.rex.shell`               | `--rex-shell`                  | `REXSHELL`                         |
| `server.rex.userSockets`         | Configure in the file          | Configure in the file              |

## Authentication

Authentication to WeTTY and authentication to a backend are separate boundaries. A configured SSH key or an accessible
Rex socket does not authenticate the browser user.

By default WeTTY signs nobody in and opens the terminal straight away. The backend asks who the visitor is: the system's
`login` for a local PTY, or the SSH server.

Without sign-in, a configured `ssh.key`, `ssh.pass` or SSH agent gives everyone who can open WeTTY that account's shell,
and a custom `--command` run as a PTY gives them the service account. WeTTY warns about a configured key or password at
startup. Put an authenticating proxy in front of such a deployment.

### Authenticating proxy

[Signing in through a proxy](proxy-auth.md) has the full rules and examples for nginx, Apache, Traefik and oauth2-proxy.

Set `server.auth.mode` to `proxy` and list actual proxy peer IPs in `server.auth.trustedProxies`. WeTTY accepts
`Remote-User` only from those peers and does not trust `X-Forwarded-For`. `server.auth.header` names another header, and
`server.auth.users` maps the names in it to usernames and refuses everyone else. With Rex, each of those usernames needs
an entry in `server.rex.userSockets`.

For a proxy on the same machine, listen on a Unix socket with `--socket` instead; `trustedProxies` is then not needed.
Anyone who can open the socket can claim any identity, so give only the proxy's account write access to it. Loopback
addresses are refused in `trustedProxies`, because every local user can connect from them.

The proxy must authenticate users, strip client-supplied identity headers, set canonical usernames, and protect the
browser connection with TLS. Proxy cookies may transit same-origin requests, but WeTTY issues no persistent login
cookie.

Each page visit signs in through the proxy again. The resulting visit credential stays in browser memory, not in
cookies, URLs, or browser storage. Pane connections and transient reconnects may reuse it until its absolute timeout
(default 3600 seconds; supported range 1–86400). A user has at most 64 visits at once; another ends the oldest.

Logout and expiry revoke the visit and disconnect its terminals. Local PTY and SSH sessions end; Rex programs continue
running and can be reattached after signing in.

A custom PTY program runs with the service account's permissions, whoever signed in, so in this mode WeTTY refuses to
start with one unless `server.auth.allowSharedCommand` is set. Set it only if every user may act as that account.

Rex always requires this mode, over a Unix socket: its users have accounts on the machine, so over TCP they could claim
to be each other.

## PTY

The PTY backend starts the configured local program in a pseudo-terminal. It needs neither SSH nor Rex. Disconnect
terminates the process; local PTY sessions do not persist across visits.

The default command runs the system's `login -h` with the visitor's address. For a custom `--command`, WeTTY starts the
program directly. The program must be installed on the host or in the container.

WeTTY handles common GNU `env -S` syntax without an external `env` program. For example,
`--command '-u SSH_AUTH_SOCK -C "${HOME}" LANG=C bash -l'` starts Bash in the service account's home directory, without
the SSH agent socket variable and with `LANG=C`. The outer single quotes keep your shell from expanding `${HOME}` before
WeTTY sees it.

- Place options first, followed by any `NAME=value` assignments, the program and its arguments. Use `-i`
  (`--ignore-environment`) to clear the environment, `-u NAME` (`--unset`) to remove a variable, `-C DIR` (`--chdir`) to
  change directory and `--` to end options. These changes apply only to the child process.
- `${NAME}` expands before options and assignments take effect. Spaces in a value stay in one argument. Single quotes or
  `\$` keep the dollar sign literal. An empty value keeps an empty argument. An unset variable only keeps an empty
  argument when quoted as `"${NAME}"`.
- Quotes group words. `\_` separates arguments outside quotes and inserts a space inside double quotes. Escapes include
  `\n`, `\t` and `\\`. An unquoted `#` at the start of a word or an unquoted `\c` ends the command.
- Wildcards, pipes and redirects are literal arguments. Use an explicit shell for those features, for example
  `--command 'sh -c "ls *.log | head"'`.

## SSH

The SSH backend is built in, using `russh`. It doesn't need `ssh` or `sshpass` to be installed.

Remote SSH authentication is separate from signing in to WeTTY through a proxy. When WeTTY holds SSH credentials itself
(`ssh.key`, `ssh.pass`, an agent, or an `IdentityFile` or `IdentityAgent` that the OpenSSH configuration gives for that
host, user and command), a signed-in visitor connects as `ssh.user`, then the configuration's `User`, or as the username
they signed in with when both are unset. `/ssh/<user>` pages cannot choose another user, and `?host=user@host` naming
another user is refused. Without server-held credentials `/ssh/<user>` still selects the user, because the SSH server
asks for that user's password.

Supported methods are `password`, `publickey` (key files, certificates and Unix SSH agents) and `keyboard-interactive`,
which servers use for one-time codes and expired passwords. `ssh.auth` lists the ones to try, in order; `none` leaves
the choice to the OpenSSH configuration. Prompts and messages follow the OpenSSH client: up to three attempts at a
password on one connection, a passphrase for an encrypted key once the server wants that key, and the server's own
questions and banner. `ssh.pass` answers a password prompt once, and a server that refuses it ends the login.

A private key that belongs to WeTTY's account must be readable by that account alone (`chmod 600`). Like the OpenSSH
client, WeTTY ignores one that others can access, and says so in the terminal.

The username comes from a `Remote-User` header, then a `/ssh/<user>` page, then `ssh.user`, and otherwise the visitor is
asked. Without `server.auth.mode: proxy` that header isn't verified: it saves typing a name, and proves nothing. If it
is sent, it must be one name of ASCII letters, digits and `_ - . @ \`: WeTTY refuses the session for any other, even an
empty one, rather than use another username. A permitted `?host=` replaces that username too: with the one in
`user@host`, or else the OpenSSH configuration's `User` or WeTTY's own account, as in `ssh <host>`.

### Host keys

| `ssh.knownHosts`    | What happens                                                                          |
| ------------------- | ------------------------------------------------------------------------------------- |
| unset (the default) | A host's first key is saved to `~/.ssh/known_hosts`; a different one later is refused |
| a file              | Only hosts already in the file are accepted, and nothing is added to it               |
| `/dev/null`         | Host keys are not checked, and WeTTY warns about it when it starts                    |

When it is unset, `UserKnownHostsFile` and `StrictHostKeyChecking` in the OpenSSH configuration apply.

If the default file can't be written, WeTTY connects anyway and warns, but it can't notice a changed key. In a
container, keep the service account's `~/.ssh` on a volume so recorded keys survive a new container. When a server was
reinstalled, remove its old entry with `ssh-keygen -R <host>`, or `ssh-keygen -R '[<host>]:<port>'` when the port
isn't 22. A key marked `@revoked` is always refused.

A `@cert-authority` entry trusts the host certificates that authority signs. `/etc/ssh/ssh_known_hosts` is read as well,
but never written. When `ssh.knownHosts` names a file, the system's file can only revoke keys, not allow hosts. Jump
hosts from the OpenSSH configuration follow that configuration instead of `ssh.knownHosts`, as with `ssh`.

### OpenSSH configuration

WeTTY reads `~/.ssh/config` and `/etc/ssh/ssh_config` of the account it runs as, like the `ssh` command. Choose another
file with `--ssh-config` or `ssh.config`, or none with `none`. The files are read again for each connection.

- WeTTY's own settings win over the files: the host, port, username, sign-in methods and `ssh.knownHosts`. The port is
  22 unless `ssh.port` says otherwise. The files' `Port` and `User` apply to jump hosts, and `User` also to visitors a
  proxy signed in.
- `Host` and `Match` blocks, `Include`, `%` tokens and `${VARIABLES}` work as in `ssh`. `Match exec`, `ProxyCommand` and
  `SendEnv` run as, or read from, WeTTY's own account, so let only trusted people edit these files. A connection is
  refused when a host or username with characters special to a shell would go into `Match exec`, `ProxyCommand` or
  `RemoteCommand`. `Match exec` commands may take 30 seconds together; after that they are stopped and the connection is
  refused.
- `Ciphers`, `MACs`, `KexAlgorithms` and `HostKeyAlgorithms` skip algorithms WeTTY doesn't have. A connection is refused
  when none are left. `HostKeyAlgorithms` names certificate algorithms separately, such as
  `ssh-ed25519-cert-v01@openssh.com`, so list those too for a `@cert-authority`.
- Connections can go through `ProxyJump` and `ProxyCommand`. Each jump host is looked up in the files on its own, and
  the visitor is asked for its password.
- Without a key in the settings or files, the usual `~/.ssh/id_*` keys are offered when `publickey` is allowed.
- `StrictHostKeyChecking ask` remembers a host's first key, because the visitor has no way to check it.

These have no effect, and WeTTY names the ones it finds for the configured host when it starts: port, agent and X11
forwarding, `LocalCommand`, `Tunnel`, `BindAddress`, Kerberos (GSSAPI), host-based authentication and PKCS#11. Security
keys (FIDO) work only through an agent. A connection is refused if its host sets `CanonicalizeHostname`,
`KnownHostsCommand`, `RevokedHostKeys` or `ProxyUseFdpass`, because ignoring those could change which server is trusted.

## Rex

The Rex backend uses `rex-rs` to reach configured account-specific local Unix sockets. Each mapped user must have a
distinct non-root OS execution account, different from the WeTTY service account. Rex's login server may provision these
servers; WeTTY does not impersonate browser users on a shared login-server connection.

The sidebar lists the user's sessions with their tabs. WeTTY starts a session when there is none. Sessions and tabs can
be created, renamed (double-click, or F2) and closed, and tabs reordered by dragging them (or with Alt and the up and
down arrows). Panes can be split, zoomed and closed, and resized by dragging the border between them, or with the arrow
keys while it has focus. Changes made in a native client show up too. Unsupported blocks and layers remain visible as
placeholders and are not destroyed.

Drag the sidebar's edge to resize it; a double click there resets it. Collapsed, the sidebar shows an icon for each tab,
grouped by session; hover one for its name, or click to open it.

Names follow what runs. A tab has the title or name of the program in its focused pane, and the folder it runs in. A
session has the name of the first folder open in it that isn't the home folder, and until then the one Rex chose. A name
given by hand stays; clear it to go back to the automatic one. These names are only WeTTY's: Rex isn't told of them.

Closing a pane, tab, or session does not ask first. Undo brings it back, with its programs still running, for as long as
Rex keeps it: about a minute. After that they are gone.

New tabs and panes run the account's own shell, or `server.rex.shell` when it is set: a path such as `/bin/zsh`, or a
name on the account's `PATH`.

Closing the browser detaches without terminating Rex programs. Panes reconnect by themselves once WeTTY can be reached
again; a pane's Reconnect button does it at once. WeTTY does not silently take control from a native client.

Ghostty binary snapshots are detected before any bytes reach xterm.js. Those streams use coalesced authoritative VT
redraws; ANSI-compatible streams retain incremental output. Formatted redraws are bounded to 1 MiB and fail explicitly
if incomplete. Native graphics compatibility is not guaranteed.

### Account and storage isolation

All workspace reads, mutations, attachments, and data tickets are authorized against the authenticated user. Session
labels and browser-provided ownership claims do not authorize access.

Socket configuration rejects root/service-account execution, unknown or duplicate account mappings, reused sockets,
wrong socket ownership, and unsafe writable ancestors. Each new connection verifies Rex's account and stable host
identity before session access.

Private user-owned `0600` sockets require WeTTY to run with sufficient privilege to connect across account boundaries. A
root service can do so, but requires careful deployment review. Group/world-writable sockets and unsafe ancestors are
rejected; a non-root ACL gateway is not supported.

Ownership records use per-account files derived from `server.rex.ownershipFile`, bound to the canonical socket and Rex
host ID. Their directory must be service-owned with mode `0700`; records and locks must be mode `0600`. The directory
must be inaccessible to mapped shell users. Unsafe paths, malformed or mismatched records, failed writes, and concurrent
writers fail closed.

Users may reach their own Rex server with native clients. OS permissions must prevent them from reaching another user's
socket or WeTTY's private state. Check groups, ACLs, sudo rights, and account privileges; this is OS-account separation,
not a container sandbox.

### Existing sessions

Unassigned sessions remain hidden. Let WeTTY initialize its private stores, stop it, then assign existing IDs in the
appropriate per-account file while preserving the socket and server binding:

```json
{
  "version": 1,
  "socket": "/run/user/1001/rex/server.sock",
  "server_id": "the-existing-stable-rex-host-id",
  "sessions": {
    "session:existing-id": "alice"
  },
  "active": {}
}
```

Keep other assignments, use canonical authenticated usernames, and never change a binding to let an unrelated server
inherit old ownership.

### Network and jump-box deployments

The implemented Rex backend accepts local Unix sockets only. Remote native Rex HTTP/WebSocket connections require an
authenticated browser identity and a protected per-account endpoint. Anonymous Rex listeners do not provide that
boundary. Do not put a network URL in `userSockets` or assume that mounting a host socket authenticates host accounts.

## Troubleshooting

- **No trusted identity was provided:** open WeTTY through the proxy, and check that it sends exactly one `Remote-User`
  header and is a trusted peer. The server log gives the exact `reason` beside `refused a sign-in`.
- **Sign-in is unavailable:** check the server logs.
- **Rex setup failure:** correct the account/socket mapping and start the account's Rex server. Startup diagnostics
  identify the failed validation.
- **Ownership storage unavailable:** check directory/file permissions, server binding, and single-writer lock.
- **Pane already open:** a pane opens in one browser tab at a time. Close it in the other tab, then use Reconnect.
- **Workspace conflict:** release the pane from the native client, refresh, and retry.

Credential failures and unavailable/unauthorized workspace IDs intentionally remain indistinguishable. Detailed setup
diagnostics are operator-facing; runtime errors do not expose other users' accounts, paths, or session metadata.

## Build requirements

Use Rust 1.89 or newer.
