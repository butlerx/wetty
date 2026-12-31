# The npm package on Node.js, published under the tags that end in -node, for setups that run
# `node ./build/main.js` or build on Node.js. containers/wetty is the image to use otherwise.

# ---------- Native server: cross-compiled for the target platform ----------
# Runs on the build machine and cross-compiles with zig, so arm images don't build Rust under emulation.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS addon
ARG TARGETPLATFORM
# The addon is a shared library loaded by musl Node.js, so it links musl dynamically.
ENV RUSTFLAGS="-C target-feature=-crt-static"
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
COPY Cargo.toml Cargo.lock clippy.toml /usr/src/app/
COPY crates /usr/src/app/crates
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-node-$TARGETPLATFORM,target=/usr/src/app/target \
    target="$(cat /rust-target)" && \
    cargo zigbuild --release --locked -p wetty-node --target "$target" && \
    cp "target/$target/release/libwetty_node.so" /wetty_server.node

# ---------- Build: the client and the CLI ----------
FROM --platform=$BUILDPLATFORM node:22.23.4-alpine AS build
RUN npm install -g pnpm@9
WORKDIR /usr/src/app
COPY . /usr/src/app
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store pnpm install --frozen-lockfile
RUN node build.js

# ---------- Production dependencies ----------
FROM node:22.23.4-alpine AS prod-deps
RUN npm install -g pnpm@9
WORKDIR /usr/src/app
COPY package.json pnpm-lock.yaml /usr/src/app/
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store pnpm install --prod --frozen-lockfile --ignore-scripts

# ---------- Final runtime image ----------
FROM node:22.23.4-alpine
LABEL maintainer="butlerx@notthe.cloud"
WORKDIR /usr/src/app
ENV NODE_ENV=production

# WeTTY starts local commands with GNU env, whose -S splits them; BusyBox has none.
RUN apk add --no-cache coreutils-env && \
    mkdir -p ~/.ssh

COPY package.json /usr/src/app/
COPY --from=prod-deps /usr/src/app/node_modules /usr/src/app/node_modules
COPY --from=build /usr/src/app/build /usr/src/app/build
COPY --from=addon /wetty_server.node /usr/src/app/build/wetty_server.node

EXPOSE 3000
ENTRYPOINT ["node", "./build/main.js"]
