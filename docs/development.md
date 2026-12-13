# Installation from Source

WeTTY can be installed from source or from npm.

To install from source run:

```bash
$ git clone https://github.com/butlerx/wetty.git
$ cd wetty
$ pnpm install
$ pnpm build
```

## Development Env

To run WeTTY in dev mode you can run `pnpm dev`.

WeTTY will then be served from `http://localhost:3000` on your machine.

The server will be using the [`conf/config.json5`](../conf/config.json5) config file and be pointing at `localhost` on
port `22`.

The sample config explicitly allows `http://localhost:3000`. Update `server.allowedOrigins` if you access the
development server through another hostname or port. Production deployments must configure their browser-facing origins
explicitly; the listen address and request Host are not trusted.

The Dev server will rebuild WeTTY when ever a file is edited and restart the server with the new build. Any current ssh
session in WeTTY will be killed and the user logged out.

Building needs a Rust toolchain as well as Node: the HTTP and Socket.IO server is a Rust crate loaded as a native addon.
`mise install` sets up both. `pnpm build` compiles the client and CLI, then the addon to `build/wetty_server.node`
(`pnpm build -- --debug` for a faster, unoptimised build).

## Source Ownership

- `crates/server/` is the server: HTTP pages, Socket.IO, sessions and terminals. It follows
  [the axum layout](https://github.com/butlerx/wetty/tree/main/crates/server): `routes/`, `middleware/`, `services/` (no
  HTTP), `models/`, and `node.rs`, the bridge Node.js loads.
- `src/client/` contains browser-only implementation, including the typed configuration editor.
- `src/server/` contains Node-only configuration, logging, and the addon loader.
- `src/protocol/` is the runtime-neutral client/server contract boundary and must not import either implementation tree.
  `crates/server/src/models/protocol.rs` enforces the same limits on the server.
- `src/server.ts` is the public package compatibility facade for `build/server.js`.

Run the Rust tests with `cargo test --workspace` (or `mise run test` for everything), and lint with
`cargo clippy --workspace --all-targets --all-features`.

Lifecycle state should follow the same pattern across runtimes: keep a small discriminated state inside a functional
closure, expose named transitions, and make disposal idempotent. Use string-literal `status` unions instead of runtime
enums, and avoid mutable module globals for per-session state.
