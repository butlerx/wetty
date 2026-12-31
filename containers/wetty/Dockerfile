# Two images, which share the stages that build them:
#   wetty       the standalone program, and what a build without --target makes
#   wetty-node  the npm package on Node.js, published under the tags that end in -node, for setups that
#               run `node ./build/main.js` or build on the image and need Node.js

# ---------- Browser client and npm package ----------
FROM --platform=$BUILDPLATFORM node:22.23.4-alpine AS js
RUN npm install -g pnpm@9
WORKDIR /usr/src/app
COPY . /usr/src/app
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store pnpm install --frozen-lockfile
RUN node build.js

# ---------- Rust: cross-compiles for the target platform ----------
# Runs on the build machine and cross-compiles with zig, so arm images don't build Rust under emulation.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS rust
ARG TARGETPLATFORM
RUN apk add -U musl-dev zig && \
    cargo install --locked cargo-zigbuild@0.25.0
RUN case "$TARGETPLATFORM" in \
      linux/amd64) echo x86_64-unknown-linux-musl ;; \
      linux/arm64) echo aarch64-unknown-linux-musl ;; \
      linux/arm/v7) echo armv7-unknown-linux-musleabihf ;; \
      linux/arm/v6) echo arm-unknown-linux-musleabihf ;; \
      *) echo "unsupported platform: $TARGETPLATFORM" >&2; exit 1 ;; \
    esac > /rust-target && \
    rustup target add "$(cat /rust-target)"
WORKDIR /usr/src/app
# The program's version comes from package.json.
COPY Cargo.toml Cargo.lock clippy.toml package.json /usr/src/app/
COPY crates /usr/src/app/crates

# ---------- wetty-node ----------
FROM rust AS addon
# The addon is a shared library loaded by musl Node.js, so it links musl dynamically.
ENV RUSTFLAGS="-C target-feature=-crt-static"
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-$TARGETPLATFORM,target=/usr/src/app/target \
    target="$(cat /rust-target)" && \
    cargo zigbuild --release --locked -p wetty-node --target "$target" && \
    cp "target/$target/release/libwetty_node.so" /wetty_server.node

# These are plain JavaScript, so any platform can install them.
FROM js AS prod-deps
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store \
    rm -rf node_modules && pnpm install --prod --frozen-lockfile --ignore-scripts

FROM node:22.23.4-alpine AS wetty-node
LABEL maintainer="butlerx@notthe.cloud"
WORKDIR /usr/src/app
ENV NODE_ENV=production
# WeTTY starts local commands with GNU env, whose -S splits them; BusyBox has none.
RUN apk add --no-cache coreutils-env && \
    mkdir -p ~/.ssh
COPY package.json /usr/src/app/
COPY --from=prod-deps /usr/src/app/node_modules /usr/src/app/node_modules
COPY --from=js /usr/src/app/build /usr/src/app/build
COPY --from=addon /wetty_server.node /usr/src/app/build/wetty_server.node
EXPOSE 3000
ENTRYPOINT ["node", "./build/main.js"]

# ---------- wetty ----------
FROM rust AS program
# The program embeds the client.
COPY --from=js /usr/src/app/build/client /usr/src/app/build/client
COPY --from=js /usr/src/app/build/sw.js /usr/src/app/build/sw.js
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-$TARGETPLATFORM,target=/usr/src/app/target \
    target="$(cat /rust-target)" && \
    cargo zigbuild --release --locked -p wetty --target "$target" && \
    cp "target/$target/release/wetty" /wetty

FROM alpine:3.24 AS wetty
LABEL maintainer="butlerx@notthe.cloud"
# Config files mounted here can be given to --conf by name.
WORKDIR /usr/src/app
# As in wetty-node.
RUN apk add --no-cache coreutils-env && \
    mkdir -p ~/.ssh
COPY --from=program /wetty /usr/local/bin/wetty
EXPOSE 3000
ENTRYPOINT ["wetty"]
