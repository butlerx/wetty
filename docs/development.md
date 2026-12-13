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
- `src/protocol/` holds the Socket.IO event types the client uses. `src/protocol/fixtures/socket-events.json` is the
  wire contract: the TypeScript tests check it against those types, and the Rust tests parse it with
  `crates/server/src/models/protocol.rs`, so a change on either side that breaks the other fails a test.
- `crates/server/templates/` holds the server-rendered HTML ([Askama](https://askama.rs/) templates, checked at compile
  time and HTML-escaped).
- `src/server.ts` is the public package compatibility facade for `build/server.js`.

Run the Rust tests with `mise run test:rust` (cargo nextest) or `cargo test --workspace`, everything with
`mise run test`, and lint with `mise run lint`. `mise run check` also audits dependencies and the GitHub Actions
workflows.

## Releases

npm users don't build Rust. Each release builds the addon for every supported platform
(`.github/workflows/addon.workflow.yml`) and publishes it as its own package from `npm/<platform>/`, such as
`@wettyoss/wetty-linux-x64-gnu`. `scripts/prepublish.js` lists them all as `wetty`'s `optionalDependencies`, so npm
installs only the one that matches the machine, and the addon loader (`src/server/native/addon.ts`) falls back to it
when there is no `build/wetty_server.node`.

To support a new platform, add a `npm/<platform>/` package, a matrix entry in the addon workflow, and its name in
`platformPackage`. Publish a new package once by hand and add this repository as its npm trusted publisher before the
release workflow can publish it.

The container image doesn't use these packages: its Dockerfile cross-compiles the addon for each image platform with
`cargo zigbuild`.

Lifecycle state should follow the same pattern across runtimes: keep a small discriminated state inside a functional
closure, expose named transitions, and make disposal idempotent. Use string-literal `status` unions instead of runtime
enums, and avoid mutable module globals for per-session state.
