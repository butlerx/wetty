# ---------- Build: the client, the CLI and the native server ----------
# Rust on Alpine targets musl; the addon is a shared library, so it can't be statically linked.
FROM rust:1-alpine AS build
ENV RUSTFLAGS="-C target-feature=-crt-static"
RUN apk add -U musl-dev nodejs npm && npm install -g pnpm@9
WORKDIR /usr/src/app
COPY . /usr/src/app
RUN --mount=type=cache,id=pnpm,target=/root/.pnpm-store pnpm install --frozen-lockfile
RUN --mount=type=cache,id=cargo,target=/usr/local/cargo/registry pnpm run build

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

RUN apk add -U coreutils libgcc openssh-client sshpass && \
    mkdir -p ~/.ssh

COPY package.json /usr/src/app/
COPY --from=prod-deps /usr/src/app/node_modules /usr/src/app/node_modules
COPY --from=build /usr/src/app/build /usr/src/app/build

EXPOSE 3000
ENTRYPOINT ["node", "./build/main.js"]
