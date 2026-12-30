# Terminal backends and authentication

Select a terminal backend with `--backend pty`, `--backend ssh`, or `--backend rex`, or set `server.backend` in the
configuration file. Backend selection is independent of `server.transport` (`auto`, `websocket`, or `sse`). If the
backend is omitted, WeTTY retains its root/localhost PTY-versus-SSH selection.

## Configuration

Authentication and Rex settings use nested objects:

```json
{
  "server": {
    "backend": "rex",
    "auth": {
      "mode": "pam",
      "pamService": "wetty",
      "sessionTimeout": 3600,
      "allowInsecure": false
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
| `server.auth.pamService`         | `--pam-service`                | `PAMSERVICE`                       |
| `server.auth.sessionTimeout`     | `--auth-session-timeout`       | `AUTHSESSIONTIMEOUT`               |
| `server.auth.allowInsecure`      | `--allow-insecure-auth`        | `ALLOWINSECUREAUTH`                |
| `server.auth.allowSharedCommand` | `--allow-shared-command`       | `ALLOWSHAREDCOMMAND`               |
| `server.auth.trustedProxies`     | `--trusted-proxy` (repeatable) | `TRUSTEDPROXIES` (comma-separated) |
| `server.rex.ownershipFile`       | `--rex-ownership-file`         | `REXOWNERSHIPFILE`                 |
| `server.rex.userSockets`         | Configure in the file          | Configure in the file              |

## Authentication

Authentication to WeTTY and authentication to a backend are separate boundaries. A configured SSH key or an accessible
Rex socket does not authenticate the browser user.

PAM is the default WeTTY authentication provider. Each new page visit or reload requires fresh login. The resulting
visit credential remains in browser memory, not cookies, URLs, or browser storage. Pane connections and transient
reconnects may reuse it until its absolute timeout (default 3600 seconds; supported range 1–86400).

Logout and expiry revoke the visit and disconnect its terminals. Local PTY and SSH sessions end; Rex programs continue
running and can be reattached after authentication.

### Secure credential transport

Password submission requires TLS at WeTTY or an explicit `server.auth.allowInsecure` exception. A loopback or Unix proxy
hop does not prove that the browser used HTTPS. Forwarded scheme headers never grant this exception automatically.

If a trusted reverse proxy terminates browser-facing TLS, explicitly enable the exception for its private connection to
WeTTY. Never enable it for an untrusted plain-HTTP browser endpoint. Local HTTP development also requires explicit
opt-in.

### PAM and containers

When using local PAM authentication on Linux, install its account policy:

```sh
sudo install -m 0644 conf/pam/wetty /etc/pam.d/wetty
```

WeTTY needs permission to authenticate through PAM and perform account checks. `server.auth.pamService` selects the
policy; the supplied policy uses local Unix accounts and rejects empty passwords.

PAM checks the accounts on the machine running WeTTY. In a container, that normally means the container's account
database, not the host's or the remote SSH/Rex server's. Do not mount the host's shadow database into the container to
make it act as remote authentication.

PAM does not switch WeTTY's UID/GID. The default local PTY command, `login`, performs its own account login. A custom
PTY program runs with the service account's permissions, whoever signed in, so WeTTY refuses to start with one unless
`server.auth.allowSharedCommand` is set. Set it only if every user who can sign in may act as that account.

PAM is supported on Linux. Other platforms fail closed when this provider is selected.

### Authenticating proxy

For trusted PTY/SSH deployments, set `server.auth.mode` to `proxy` and list actual proxy peer IPs in
`server.auth.trustedProxies`. WeTTY accepts `Remote-User` only from those peers and does not trust `X-Forwarded-For`.

For a proxy on the same machine, listen on a Unix socket with `--socket` instead; `trustedProxies` is then not needed.
Anyone who can open the socket can claim any identity, so give only the proxy's account write access to it. Loopback
addresses are refused in `trustedProxies`, because every local user can connect from them.

The proxy must authenticate users, strip client-supplied identity headers, set canonical usernames, and protect the
browser connection with TLS. Proxy cookies may transit same-origin requests, but WeTTY issues no persistent login
cookie.

IP-only proxy authentication is not suitable for untrusted users with shell access on the proxy's host: they can
originate requests from the same address. Local account-isolated Rex therefore requires PAM and rejects this proxy mode.

### Explicit anonymous access

`server.auth.mode: "disabled"` permits anonymous PTY/SSH access. Enable it only in a deliberately trusted environment.
Rex rejects anonymous access because it cannot assign a verified user to an execution account.

## PTY

The PTY backend uses `portable-pty` to start the configured local program. It needs neither SSH nor Rex. Disconnect
terminates the process; local PTY sessions do not persist across visits.

## SSH

The SSH backend uses `russh` directly, requests a remote PTY, and starts a shell or the configured remote command. It
does not launch `ssh`/`sshpass` or allocate a local PTY.

Remote SSH authentication is separate from the WeTTY login provider. An SSH password prompt may follow browser login.
When WeTTY holds SSH credentials itself (`ssh.key`, `ssh.pass`, an agent, or an `IdentityFile` or `IdentityAgent` in the
OpenSSH configuration), a signed-in visitor connects as `ssh.user`, then the configuration's `User`, or as the username
they signed in with when both are unset. `/ssh/<user>` pages cannot choose another user, and `?host=user@host` naming
another user is refused. Without server-held credentials `/ssh/<user>` still selects the user, because the SSH server
asks for that user's password.

Supported methods are `password` and `publickey`, including configured keys and Unix SSH agents. The legacy
`ssh.auth: "none"` means no preference restriction among supported methods, not anonymous SSH login.

Configure a known-hosts file containing independently verified host keys. The default is the service account's
`~/.ssh/known_hosts`. Unknown, changed, revoked, and bypassed (`/dev/null`) host keys are rejected.

Select an OpenSSH configuration file with `--ssh-config` or `ssh.config`. Supported settings include `Host` patterns and
negation, `HostName`, `User`, `Port`, ordered `IdentityFile` entries, `UserKnownHostsFile`, `PreferredAuthentications`,
`IdentityAgent`, `IdentitiesOnly`, `Include`, and supported `Match all/host/originalhost` conditions. Host aliases are
resolved before connecting; trust checks use the effective hostname and port.

Explicit WeTTY port/authentication/known-host settings and permitted URL overrides take precedence over file defaults.
Unspecified fields use matched file values, then backend defaults. A configured `User` supplies the account before an
interactive username prompt. An already-selected account is not replaced by a file default.

Configuration commands are never executed. Unsupported proxy, forwarding, canonicalization, command, and Match criteria
are rejected, including directives hidden by `IgnoreUnknown`; full OpenSSH compatibility is not implied. Host
verification bypasses such as `StrictHostKeyChecking no` remain rejected. Use config files and include trees controlled
by trusted operators, especially when WeTTY is privileged.

Keyboard-interactive authentication and host certificates are not supported. Encrypted/private or public-only identities
can use matching keys in a provisioned SSH agent; `IdentitiesOnly` excludes unrelated agent identities. The backend does
not mutate the process-wide agent environment when using `IdentityAgent`.

## Rex

The Rex backend uses `rex-rs` to reach configured account-specific local Unix sockets. Each mapped user must have a
distinct non-root OS execution account, different from the WeTTY service account. Rex's login server may provision these
servers; WeTTY does not impersonate browser users on a shared login-server connection.

The workspace supports session creation, selection, renaming, and deletion; tab creation, selection, renaming,
reordering, and closing; and pane splitting, resizing, focus, and closing. It reconciles native-client layout changes.
Unsupported blocks and layers remain visible as placeholders and are not destroyed.

Closing the browser detaches without terminating Rex programs. Use a pane's Reconnect action or workspace Refresh after
a transport interruption. Explicitly closing a pane, tab, or session is destructive. WeTTY does not silently take
control from a native client.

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
authenticated browser identity and a protected per-account endpoint. Container-local PAM and anonymous Rex listeners do
not provide that boundary. Do not put a network URL in `userSockets` or assume that mounting a host socket authenticates
host accounts.

## Troubleshooting

- **Too many sign-in attempts:** wait the displayed retry interval.
- **Password sign-in requires HTTPS:** use the secure URL, or have the operator explicitly configure a trusted
  TLS-termination exception.
- **Authentication unavailable:** check the PAM policy, modules, and service permissions. Logs include the service/error
  code, never the password.
- **Rex setup failure:** correct the account/socket mapping and start the account's Rex server. Startup diagnostics
  identify the failed validation.
- **Ownership storage unavailable:** check directory/file permissions, server binding, and single-writer lock.
- **Workspace conflict:** release the pane from the native client, refresh, and retry.

Credential failures and unavailable/unauthorized workspace IDs intentionally remain indistinguishable. Detailed setup
diagnostics are operator-facing; runtime errors do not expose other users' accounts, paths, or session metadata.

## Build requirements

Use Rust 1.89 or newer. Builds need no PAM headers or libraries, including cross-compiled ones: WeTTY loads
`libpam.so.0` at the first password sign-in. PAM sign-in needs that library, the configured policy, and its modules on
the machine running WeTTY; without them WeTTY starts, but refuses passwords and logs why.
