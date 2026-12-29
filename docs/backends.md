# Terminal backends and authentication

This branch is a runnable implementation draft. Select one backend per deployment with `--backend pty`, `--backend ssh`,
or `--backend rex`, or set `server.backend` in the JSON5 configuration. Backend selection is separate from
`server.transport` (`auto`, `websocket`, or `sse`). Omitting the backend retains the old root/localhost PTY-versus-SSH
selection.

## Authentication

PAM authentication against local Unix accounts is required by default. Opening or reloading WeTTY starts a new browser
visit and requires fresh login. That visit's bounded credential is held only in browser memory; pane connections and
transient reconnects may reuse it. Logout revokes the visit and disconnects its terminals. Rex programs continue
running.

Install the dedicated local-account policy on Linux:

```sh
sudo install -m 0644 conf/pam/wetty /etc/pam.d/wetty
```

The server needs permission to authenticate local accounts through PAM. Containers authenticate their own account
database, not the host's. PAM checks credentials and account validity; **it does not switch the server's UID/GID**. The
default PTY command remains `login`, which performs its own account login. A custom PTY command runs with the WeTTY
service account's permissions. Do not expose a privileged custom shell to untrusted accounts.

PAM passwords require HTTPS, an explicitly permitted insecure setup, or an actual loopback peer. For TLS termination on
a private proxy-to-server connection, explicitly configure `server.allowInsecureAuth`; never rely on a forwarded scheme
header to establish trust. Do not expose an insecure credential endpoint to an untrusted network.

Configuration:

```json
{
  "server": {
    "authMode": "pam",
    "pamService": "wetty",
    "authSessionTimeout": 3600,
    "allowInsecureAuth": false
  }
}
```

PAM is implemented on Linux. Other platforms fail closed with this mode; PTY/SSH may use an explicitly configured proxy
where native PAM is unavailable. The hardened Rex draft currently requires Linux PAM. Errors never select another
authentication mode automatically.

### Authenticating proxy

For trusted PTY/SSH deployments, `server.authMode: "proxy"` accepts `Remote-User` only from an actual TCP peer IP
explicitly listed in `server.trustedProxies`. WeTTY does not trust `X-Forwarded-For` or arbitrary browser identity
headers. The proxy must authenticate the user, remove client-supplied identity headers, and provide a stable canonical
username. It must protect the browser-facing connection with TLS. A Unix listener currently has no verified proxy peer
identity and cannot satisfy proxy authentication.

```json
{
  "server": {
    "authMode": "proxy",
    "trustedProxies": ["127.0.0.1"]
  }
}
```

Proxy login issues a fresh WeTTY visit credential. Same-origin requests allow the authenticating proxy's existing
cookies; WeTTY does not issue a persistent login cookie or treat cookies as PAM authentication. The proxy's own session
may satisfy login without another password prompt. A configured SSH key/password or accessible Rex socket is not browser
authentication.

`server.authMode: "disabled"` is an explicit anonymous-access opt-in for PTY/SSH. Rex rejects this configuration because
per-user isolation requires a stable authenticated identity. Never enable anonymous access on an untrusted network.

The hardened Rex draft also rejects proxy mode: a local shell user can forge `Remote-User` from a trusted loopback IP. A
protected, authenticated gateway channel is required before external identity delegation can safely serve these users.

## PTY

The PTY backend uses `portable-pty` to launch the configured local program. It needs no SSH or Rex server. Disconnect
ends its process; this draft does not add persistent local sessions.

## SSH

The SSH backend uses `russh` directly, without launching `ssh` or `sshpass` or allocating a local PTY. It requests a
remote PTY and shell, or executes the configured remote command. Remote authentication is separate from the browser's
PAM gate; an SSH password prompt may therefore follow browser login.

Supported authentication methods are `password` and `publickey`, including configured private keys and Unix SSH agents.
The legacy `ssh.auth: "none"` means unrestricted preference among these supported methods, not anonymous SSH login.

Configure a known-hosts file that pins the destination's actual hostname and port. The default is the service account's
`~/.ssh/known_hosts`; `/dev/null`, unknown keys, changed keys, and explicitly revoked keys are rejected. Populate trust
only after independently verifying the destination fingerprint.

Draft limitations are explicit: keyboard-interactive authentication, OpenSSH `-F` configuration files, host
certificates, and the full OpenSSH known-host pattern/configuration language are not supported. Unsupported
authentication/config options fail rather than silently changing security behavior. Encrypted private keys that require
an additional key passphrase are not interactively unlocked by this draft; use a suitably provisioned agent.

## Rex

The Rex backend uses `rex-rs` to connect to operator-configured **per-user local Rex servers**. A single shared-account
socket is rejected: shells running as one account could otherwise access other sessions and WeTTY's ownership store.
Rex's login server may provision these account-specific servers, but this draft does not impersonate browser users on
one login-server connection.

```json
{
  "server": {
    "backend": "rex",
    "rexUserSockets": {
      "alice": "/run/user/1001/rex/server.sock",
      "bob": "/run/user/1002/rex/server.sock"
    },
    "rexOwnershipFile": "/var/lib/wetty/private/rex-owners.json",
    "authMode": "pam"
  }
}
```

Users can create, select, rename, and delete their sessions; create, select, rename, reorder, and close tabs; and split,
resize, focus, and close panes. The UI reconciles native-client layout changes. Unsupported blocks/layers are shown as
placeholders and are not destroyed. Use a pane's Reconnect action or workspace Refresh after a transport interruption.
Rex is authoritative for program and layout state. The client does not silently take a pane from a native owner.

Rex 1.0.1 sends native Ghostty binary snapshots. The draft detects that format before forwarding any bytes and uses
coalesced, authoritative VT redraws for xterm.js. It does not mix separately fetched snapshots with incremental output.
ANSI-compatible streams retain the incremental path. Native snapshot redraws are bounded to 1 MiB; larger formatted
screens fail explicitly rather than producing a partial repaint. Native graphics and redraw performance need further
validation.

### Per-user ownership

Every workspace read, attach, mutation, and data-ticket request is authorized against the authenticated username and
routed only to that account's configured socket. Different users have separate OS execution accounts, session lists, and
last-selected sessions. Guessing another user's IDs cannot bypass authorization.

Map canonical OS usernames explicitly with `server.rexUserSockets`. Unknown accounts, root, the WeTTY service account,
reused sockets, and socket/account mismatches are refused. The connected Rex server's reported account must match the
requested identity before session access. There is no shared-socket fallback, and the legacy `rexSocket` option alone
cannot enable this backend.

Ownership is held in private durable per-account stores derived from `rexOwnershipFile`, each bound to its canonical
socket and Rex's stable host ID. Their parent directory must be owned by the separate WeTTY service account and mode
`0700`; JSON and lock files must be private (`0600`). Mapped shell users must have no access to the service account's
files or credentials. Concurrent writers, unsafe paths/files, malformed records, and failed writes are refused. Do not
share these ownership stores among independent WeTTY processes. Browser-provided claims and mutable labels never
authorize access.

Provision socket access deliberately so WeTTY can connect without giving Alice access to Bob's socket or private Rex
state. With private `0600` user-owned sockets, WeTTY needs root privilege to cross those account boundaries; this gives
the service substantial privilege and requires a reviewed deployment. The draft rejects group/world-writable sockets and
ancestors, so it does not claim support for a non-root ACL-based gateway. Do not put all users into a group that grants
access to every Rex socket.

Existing unassigned Rex sessions are hidden. An operator may assign existing IDs while WeTTY is stopped, preserving the
store's socket and server binding:

```json
{
  "version": 1,
  "socket": "/run/user/1000/rex/server.sock",
  "server_id": "the-existing-stable-rex-host-id",
  "sessions": {
    "session:existing-id": "alice"
  },
  "active": {}
}
```

Let WeTTY initialize the private store first, then stop it before editing. Use canonical authenticated usernames and
retain other assignments. Never change the server binding to make an unrelated Rex server inherit old assignments.

Native access to a user's own Rex socket is permitted; OS-account separation must prevent access to another user's
socket, files, and programs. This is not a container sandbox: normal filesystem ACLs, group memberships, sudo rights,
account privileges, and service secrets remain part of the deployment's security boundary. Do not give mapped users
privilege to become the WeTTY account or another mapped account.

## Troubleshooting

Sign-in and workspace errors include a next step rather than a generic connection failure:

- **Too many sign-in attempts:** wait the displayed retry interval before submitting again.
- **Password sign-in requires HTTPS:** use the secure browser-facing URL. Only explicitly permit insecure auth on a
  trusted proxy-to-server connection.
- **Authentication unavailable:** an administrator should check the configured PAM policy, installed modules, and server
  permissions. Server logs include the PAM service and error code, never the password.
- **Rex setup failure:** startup diagnostics identify missing account mappings, invalid sockets, unsafe permissions, and
  service-account collisions. Configure a running, account-specific socket in `server.rexUserSockets`.
- **Ownership storage unavailable:** verify the service-owned `0700` directory, `0600` records, server binding, and
  single-writer lock.
- **Workspace conflict:** release the pane from a native client, refresh the workspace, and retry.

Invalid credentials and unavailable or unauthorized workspace IDs intentionally remain indistinguishable. Detailed Rex
configuration diagnostics are operator-facing; runtime errors do not expose other users' usernames, paths, or session
metadata.

## Build and verification

The draft requires Rust 1.89 or newer. On Debian/Ubuntu, native Linux builds additionally need PAM development headers
and libclang (for example, `libpam0g-dev` and `libclang-dev`). Runtime systems need libpam and the configured PAM
policy/modules.

Native Linux compilation, Rust unit/integration tests, TypeScript compilation, browser unit tests, and client bundling
are covered. A live Rex 1.0.1 check verified shell I/O, snapshot reattachment, tabs, and splits before the stricter
per-account topology was added; that shared-account setup is now intentionally rejected. It does not prove hardened
multi-user deployment behavior. A temporary live OpenSSH server verified native key authentication, strict host pinning,
remote PTY execution, output, and exit handling. These checks used explicitly configured proxy identity mode.

Successful PAM login with real OS credentials, end-to-end account-separated Rex deployment, and visual browser
verification still require deployment testing. Cross-compiled container/release builds need target PAM libraries/headers
and are not verified by this draft.
