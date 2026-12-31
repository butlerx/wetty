# Installation from Source

To install WeTTY without building it, see the [README](../README.md#install).

[mise](https://mise.jdx.dev/getting-started.html) installs the pinned Node, pnpm, Rust and other build tools. See
[backend and authentication setup](backends.md) before running it.

To install from source run:

```bash
$ git clone https://github.com/butlerx/wetty.git
$ cd wetty
$ mise install
$ mise run install
$ mise run build
```

## Development Env

To run WeTTY in dev mode you can run `mise run dev`.

WeTTY will then be served from `http://localhost:3000` on your machine.

The server uses [`conf/config.json5`](../conf/config.json5). It opens an SSH terminal to this machine, or `login` when
run as root; see [terminal backends](backends.md).

The sample config explicitly allows `http://localhost:3000`. Update `server.allowedOrigins` if you access the
development server through another hostname or port. Production deployments must configure their browser-facing origins
explicitly; the listen address and request Host are not trusted.

The dev server rebuilds whatever you edit (the client, the CLI, or the Rust server, with
[watchexec](https://watchexec.github.io/)) and restarts WeTTY with the new build. Any current ssh session in WeTTY will
be killed and the user logged out.

Building needs a Rust toolchain as well as Node: the HTTP and terminal server is a Rust crate loaded as a native addon.
`mise install` sets up both. `mise run build` compiles the client and CLI, and the addon to `build/wetty_server.node`
(`mise run //crates/node:build --debug` for a faster, unoptimised addon).

`mise run build:js`, then `mise run //crates/wetty:build`, builds the standalone `wetty` program, which needs no Node to
run, and prints where it is.

The repository is a [mise monorepo](https://mise.jdx.dev/tasks/monorepo.html): the root is the npm package and each
crate under `crates/` is a project with its own tasks. `mise tasks --all` lists them.

### Rex backend

The Rex backend needs root, sign-in through a proxy, and an account per user, so there is a container setup for it:

```sh
docker compose -f containers/compose.rex.yaml up --build
```

Open `http://localhost:3001` and sign in as `alice` or `bob`; each password is the same as the name. Each has an account
with its own Rex server. Run the command again after a change to rebuild and restart WeTTY. That, like `down`, deletes
the accounts' sessions and files.

To change to the other user, sign out and in again.

## Source Ownership

- `crates/server/` is the server: HTTP pages, the WebSocket and event-stream transports, sessions and terminals. It
  follows [the axum layout](https://github.com/butlerx/wetty/tree/main/crates/server): `routes/`, `middleware/`,
  `services/` (no HTTP), `models/`, and `settings.rs`, which checks the settings it is given.
- `crates/cli/` is the `wetty` command: flags, config file and signals. The next two share it.
- `crates/wetty/` is the standalone program: the command with the browser client embedded.
- `crates/node/` is the addon Node.js loads: the command for the npm package's `wetty`, and `start()` for the JavaScript
  API.
- `src/client/` contains browser-only implementation.
  - `api/` holds the requests to the server, and `state/` what the page knows and how it changes. Neither touches the
    DOM; ESLint enforces it.
  - `ui/` holds [Preact](https://preactjs.com/) components, which read the signals in `state/` and call its actions.
  - `wetty/` runs the terminals and signs visitors in.
- `src/server/` contains the JavaScript API's types, logging, and the addon loader.
- `src/protocol/` holds the wire protocol the client speaks (`messages.ts`). `src/protocol/fixtures/messages.json` is
  the contract: the TypeScript tests check it against those types, and the Rust tests parse it with
  `crates/server/src/models/protocol.rs`, so a change on either side that breaks the other fails a test.
- `src/client/wetty/transport.ts` connects the browser: a WebSocket, falling back to server-sent events.
- `crates/server/templates/` holds the server-rendered HTML ([Askama](https://askama.rs/) templates, checked at compile
  time and HTML-escaped).
- `src/server.ts` is the public package compatibility facade for `build/server.js`.

Run every project's tests with `mise run '//...:test'`, or one project's with `mise run test` (TypeScript) or, with
cargo nextest, `mise run //crates/server:test`, `//crates/cli:test` or `//crates/wetty:test`. `mise run lint` runs
ESLint and clippy, and `mise run format` runs Prettier, tombi and `cargo fmt`. `mise run check` runs every check,
including the dependency audit and the GitHub Actions lint. CI runs these same tasks.

## Git Hooks

WeTTY uses [prek](https://prek.j178.dev/) for Git hooks, configured in `prek.toml`. After installing the tools and npm
dependencies above, enable the hooks once per checkout:

```sh
mise run hooks
```

This installs both `pre-commit` (formatting and linting) and `commit-msg` (Conventional Commits). It replaces old Husky
hooks and clears the legacy local `core.hooksPath = .husky` setting, if present.

To run every pre-commit check without making a commit:

```sh
mise run pre-commit
```

CI runs the same `prek.toml` checks with `j178/prek-action`. Node and pnpm must be available when committing for the
ESLint and Prettier hooks; activate mise in your shell as described in its getting-started guide.

## Releases

npm users don't build Rust. Each release builds the addon for every platform in the matrix of
`.github/workflows/addon.workflow.yml` and publishes it as its own package, such as `@wettyoss/wetty-linux-x64-gnu`.
`mise run release:stage` generates those packages under `npm/` from the built addons, and lists them all as `wetty`'s
`optionalDependencies`, so npm installs only the one that matches the machine. The addon loader
(`src/server/native/addon.ts`) falls back to it when there is no `build/wetty_server.node`.

To support a new platform, add a matrix entry to the addon workflow and teach `platformPackage` its name; a test checks
the two agree. Publish a new package once by hand and add this repository as its npm trusted publisher before the
release workflow can publish it.

Each release also builds the standalone program for the same platforms (`.github/workflows/binary.workflow.yml`; a test
checks that the two lists agree) and attaches the archives and their `SHA256SUMS` to the GitHub release.

The container images don't use these packages either; their Dockerfiles cross-compile for each image platform with
`cargo zigbuild`. `containers/wetty/` holds only the standalone program, and `containers/wetty-node/` is the npm package
on Node.js, which the same workflow publishes under tags that end in `-node`.

Define project-owned Rust errors with `thiserror::Error`, concrete variants, and typed sources. Preserve structured
errors until the HTTP or NAPI boundary; do not erase causes into arbitrary strings or `Box<dyn Error>`. Value and
lifecycle enums are not errors and should use ordinary formatting traits.

Lifecycle state should follow the same pattern across runtimes: keep a small discriminated state inside a functional
closure, expose named transitions, and make disposal idempotent. Use string-literal `status` unions instead of runtime
enums, and avoid mutable module globals for per-session state.
