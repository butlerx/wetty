#!/bin/bash
# Starts a Rex server for each account, then WeTTY. The container stops when any of them does.
set -euo pipefail

accounts=(alice bob)
# The nginx image's group, the only one besides root that may open WeTTY's socket.
proxy_group=101

for account in "${accounts[@]}"; do
  folder="/run/rex-accounts/$account"
  socket="$folder/server.sock"
  install -d -m 700 -o "$account" -g "$account" "$folder"
  rm -f "$socket"
  (
    cd "/home/$account"
    exec env -i HOME="/home/$account" USER="$account" LOGNAME="$account" SHELL=/bin/bash \
      PATH="$PATH" LANG=C.UTF-8 su-exec "$account" rex server run --listen "unix://$socket"
  ) &
done

# WeTTY checks every socket when it starts.
for account in "${accounts[@]}"; do
  for _ in {1..100}; do
    [[ -S "/run/rex-accounts/$account/server.sock" ]] && continue 2
    sleep 0.1
  done
  echo "Rex didn't start for $account" >&2
  exit 1
done

install -d -m 700 /var/lib/wetty
install -d -m 2750 -g "$proxy_group" /run/wetty
rm -f /run/wetty/wetty.sock
(
  umask 007
  exec node ./build/main.js --conf /etc/wetty.json "$@"
) &

stop() {
  local running
  mapfile -t running < <(jobs -p)
  kill "${running[@]}" 2>/dev/null || true
}
trap stop TERM INT

status=0
wait -n || status=$?
stop
wait || true
exit "$status"
