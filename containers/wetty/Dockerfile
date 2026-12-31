# ---------- Browser client, which the program embeds ----------
FROM --platform=$BUILDPLATFORM node:22.23.4-alpine AS client
RUN npm install -g pnpm@9
WORKDIR /usr/src/app
COPY . /usr/src/app
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store pnpm install --frozen-lockfile
RUN node build.js

# ---------- WeTTY: cross-compiled for the target platform ----------
# Runs on the build machine and cross-compiles with zig, so arm images don't build Rust under emulation.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS program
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
# The version comes from package.json.
COPY Cargo.toml Cargo.lock clippy.toml package.json /usr/src/app/
COPY crates /usr/src/app/crates
COPY --from=client /usr/src/app/build/client /usr/src/app/build/client
COPY --from=client /usr/src/app/build/sw.js /usr/src/app/build/sw.js
RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-$TARGETPLATFORM,target=/usr/src/app/target \
    target="$(cat /rust-target)" && \
    cargo zigbuild --release --locked -p wetty --target "$target" && \
    cp "target/$target/release/wetty" /wetty

# ---------- Final runtime image ----------
FROM alpine:3.24
LABEL maintainer="butlerx@notthe.cloud"
# Config files mounted here can be given to --conf by name.
WORKDIR /usr/src/app

# WeTTY starts local commands with GNU env, whose -S splits them; BusyBox has none.
RUN apk add --no-cache coreutils-env && \
    mkdir -p ~/.ssh

COPY --from=program /wetty /usr/local/bin/wetty

EXPOSE 3000
ENTRYPOINT ["wetty"]
