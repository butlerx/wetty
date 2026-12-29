---
date: 2026-12-29
topic: terminal-backends
status: implementation-draft
---

# PTY, SSH, and Rex Backends

## Problem Frame

Build a runnable WeTTY draft with three explicit backends, mandatory authentication, and a Rex workspace with sessions,
tabs, and panes. A shared Rex server must not cause different authenticated users to share a workspace or gain access to
each other's sessions through WeTTY.

---

## Key Decisions

- Provide three logical backends: PTY, SSH, and Rex, selected by server configuration.
- Use Rust crates where appropriate instead of SSH or Rex CLI subprocess wrappers. PTY still launches its local program.
- Connect to Rex locally and build the session/tab/pane interface.
- Require local OS-account authentication by default, with explicit configuration for disabling authentication or using
  a trusted external source.
- Require fresh authentication on each browser visit/reload. Pane connections and transient reconnects may share that
  visit's bounded authentication lease; do not persist it in browser storage.
- Isolate Rex sessions and execution between untrusted authenticated users. This supersedes both the shared global list
  and shared-account UI-only separation.
- Use explicitly configured per-user local Rex sockets, with separate OS execution accounts, verified server account
  identity, and WeTTY-owned private authorization storage. A single service-account socket must fail closed.

---

## Requirements

**Backends** — distinct implementations, common terminal I/O.

- R1. PTY launches a local terminal process; SSH uses a library-backed SSH connection and remote PTY channel; Rex
  connects directly to the configured local server. Backend selection is independent of WebSocket/SSE transport
  selection.
- R2. Share terminal output, input, resize, and lifecycle contracts without forcing SSH or Rex through a local
  subprocess/PTY implementation.
- R3. Preserve PTY/SSH terminal behavior and explicitly address SSH authentication, host-key verification, and
  configuration compatibility during migration. Do not silently weaken host-key verification.

**Rex workspace** — per-user sessions with shared native state.

- R4. Show only Rex sessions explicitly assigned to the authenticated user. Validate ownership server-side before
  listing details, attaching terminals, obtaining data tickets, or mutating sessions, tabs, panes, and focus. Guessing
  an identifier must not bypass these checks.
- R5. Render Rex sessions, windows as tabs, and terminal blocks as split panes. Provide session/window creation and
  renaming, tab selection, pane splitting and resizing, and explicit close actions where supported by Rex. Unsupported
  and nonterminal blocks must have clear states, not crash the workspace.
- R6. Rex is authoritative for layout and terminal state. Reconcile native-client changes, closed objects, and
  connection loss without maintaining a competing layout model.
- R7. Associate workspace selection and reconnect with the authenticated user. Never choose a global last-used session.
  Leaving/reloading WeTTY detaches without destroying Rex terminals; explicit close remains separate.
- R8. Record session ownership durably in server-controlled state, not session labels, browser claims, or first-visitor
  adoption. Unassigned existing sessions remain hidden until explicitly assigned by an operator. Scope records to the
  configured Rex server identity and avoid ownership races.

**Authentication and authorization** — default deny before backend access.

- R9. Authenticate before launching a PTY/SSH terminal or accessing any Rex workspace or stream. Missing, invalid,
  expired, or revoked authentication must not cause backend activity. Protect both WebSocket and SSE paths,
  input/control POSTs, and workspace endpoints.
- R10. Use local OS-account authentication through PAM where supported, including account checks. Unsupported
  platforms/providers and configuration failures fail closed. Do not treat a configured SSH key/password, an accessible
  Rex socket, or a username hint as browser authentication.
- R11. Authentication may be explicitly disabled or satisfied by a configured external identity source. Trust proxy
  identity only from explicitly configured, verified proxy peers; a client-supplied `Remote-User` header is not proof of
  identity. The hardened Rex draft requires PAM and rejects IP-only proxy identity because local shell users can share
  the proxy's source IP; protected identity delegation is deferred.
- R12. Keep bounded visit credentials in memory, not URLs, browser storage, logs, or service-worker caches.
  Reauthenticate after reload. Logout revokes that visit and detaches its terminals without destroying persistent Rex
  programs.
- R13. Rate-limit authentication attempts, bound request sizes, return generic credential failures, and avoid exposing
  or logging passwords. Require secure credential transport except explicitly permitted local/development or
  TLS-terminating-proxy configurations.
- R14. Expose workspace and persistence controls according to backend capabilities. Do not require PTY/SSH to emulate
  Rex persistence.
- R15. Route each authenticated user only to an explicitly configured local Rex socket for their OS account. Reject
  root, service-account execution, unknown users, duplicate socket assignments, and socket/server account mismatches
  before exposing sessions. Do not impersonate browser identity on a shared login-server connection.
- R16. Keep per-account ownership state and service credentials outside all mapped shell users' access. Native access to
  one's own Rex server must not grant access to another user's server or WeTTY's identity/ownership state. Deployment
  ACLs, sudo rights, and account groups must preserve this boundary.

---

## Acceptance Examples

- AE1. **Covers R4, R7, R8, R15, R16.** Alice and Bob authenticate to one WeTTY deployment with separate
  account-specific Rex sockets. Each sees and reconnects only to their assigned sessions. Bob's forged request naming
  Alice's session/block is rejected before a Rex call; Bob's native CLI cannot reach Alice's server or edit WeTTY's
  ownership files.
- AE2. **Covers R7, R9, R12.** Alice reloads WeTTY and must authenticate again. Her Rex program continues running; after
  login she can restore her workspace. Logout makes old visit credentials unusable.
- AE3. **Covers R4, R6, R8.** A native client changes an assigned session's layout; its owner sees the update in WeTTY.
  An unrelated or unassigned native session is not automatically adopted or exposed.
- AE4. **Covers R9, R10, R11.** An unauthenticated browser sends a fabricated `Remote-User` header or a known Rex
  session ID. No terminal is started and no workspace data is returned. A valid identity from an explicitly trusted
  proxy can satisfy the PTY/SSH gate in a trusted deployment; the hardened Rex draft rejects proxy mode.
- AE5. **Covers R1, R3, R14.** PTY and SSH remain usable without Rex and do not show unsupported Rex workspace controls.
  SSH host-key failure rejects the connection rather than silently accepting it.

---

## Scope Boundaries

- Keep WebSocket/SSE support separate from backend selection; no browser profile chooser in this draft.
- No remote Rex hosts, automatic Rex installation, floating layers, custom Lua UI, or file-viewer implementation.
- No persistent PTY/SSH session manager.
- Per-user isolation combines WeTTY's HTTP/transport authorization with separate OS-account Rex execution. This is not a
  container sandbox; account privileges and filesystem ACLs remain explicit deployment responsibilities.
- Rex login-server may provision per-account servers, but direct account-selection/peer-identity delegation through its
  shared entry point is outside this draft.
- Existing unassigned Rex sessions are hidden, not automatically assigned by names or observation.

---

## Dependencies and Validation

- Retain `portable-pty`; evaluate `russh` for async SSH and `rex-rs` for local Rex control/data APIs.
- Validate PAM linking, service configuration, canonical account identity, and fail-closed behavior on unsupported
  systems.
- Validate SSH keys/agents, encrypted keys, password and keyboard-interactive authentication, known-hosts behavior, and
  existing OpenSSH configuration options. Unsupported options must be explicit.
- Validate Rex API revision compatibility, snapshots and metadata with xterm.js, output backpressure, block ownership,
  and stream resume.
- Use durable, private, atomic per-account ownership storage with explicit server/session bindings; do not rely on
  mutable Rex labels for authorization.
- Validate socket owner UID and server-reported account against the mapped OS identity, and reject execution as the
  WeTTY service account. Verify deployment cannot grant mapped users access to another socket or service-owned
  credentials.
- Relevant existing code: `crates/server/src/services/sessions.rs`, `crates/server/src/services/terminals.rs`,
  `crates/server/src/services/commands/ssh.rs`, `crates/server/src/routes/terminals.rs`, and
  `src/client/wetty/transport.ts`.

---

## Success Criteria

- Each backend works independently through existing browser transports.
- OS-account authentication is required per browser visit unless an explicit, validated alternative applies.
- Cross-user Rex listing, attachment, mutation, and reconnect are rejected server-side; native shell access cannot
  bypass the OS-account boundary.
- Sessions, tabs, and split panes remain usable through native-client changes and browser reconnects.
- Tests cover unauthenticated and cross-user requests, token expiry/logout, ownership persistence/races, terminal I/O,
  and frontend disposal.

---

## Implementation-Time Decisions

- Verify exact crate APIs, platform support, and supported SSH configuration before adoption.
- Choose a secure PAM service and deployable service configuration; do not invent account-switching guarantees that the
  selected process model does not provide.
- Define clear behavior for a pane controlled by another native Rex client; avoid silently stealing ownership.
- Define an explicit operator workflow for assigning existing sessions, and fail safely if ownership storage cannot be
  read or updated.
- Preserve or explicitly migrate existing automatic PTY/SSH configuration while making the new backend selection clear.

---

## Next Steps

Implement and test the runnable draft on `feat/terminal-backends-auth`. Do not push or open a PR without a separate
request.
