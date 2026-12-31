# For development only: WeTTY's own image, with Rex and two accounts to sign in as.
# `wetty` is that image, which containers/compose.rex.yaml builds first.
FROM wetty

# The install script adds Rex's signed package repository. su-exec starts each account's server.
RUN apk add --no-cache bash su-exec && \
    wget -qO- https://pkgs.superlogical.com/rex/install.sh | sh && \
    adduser -D -s /bin/bash alice && \
    adduser -D -s /bin/bash bob

COPY wetty.json /etc/wetty.json
COPY --chmod=755 entrypoint.sh /usr/local/bin/entrypoint.sh
ENTRYPOINT ["entrypoint.sh"]
