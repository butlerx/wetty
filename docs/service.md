## Run WeTTY as a service daemon

### systemd

[Install WeTTY](../README.md#install) to `/usr/local/bin`. Its archive also has a systemd unit, `wetty.service`:

```bash
curl -fsSL https://github.com/butlerx/wetty/releases/latest/download/wetty-linux-x64-musl.tar.gz | tar -xz wetty.service
sudo install -m 644 wetty.service /etc/systemd/system/
sudo systemctl edit --full wetty
sudo systemctl enable --now wetty
```

In the editor, set `--allowed-origin` in `ExecStart` to the origin users open WeTTY from. The unit listens on
`127.0.0.1:3000`, for a proxy on the same machine; change `-p` and `--host` there too.

If you installed with npm, the unit is in `$(npm root -g)/wetty/conf/wetty.service`. If `command -v wetty` shows a
different path from `/usr/local/bin/wetty`, use that path in `ExecStart`.

The log goes to the journal: `journalctl -u wetty`.

### Upstart

The npm package and the repository have an Upstart job,
[`conf/wetty.conf`](https://github.com/butlerx/wetty/blob/main/conf/wetty.conf):

```bash
sudo cp wetty.conf /etc/init/
sudo start wetty
```

To change the port or keep a log file, change its last line, for example:

```bash
exec sudo -u root wetty -p 80 >> /var/log/wetty.log 2>&1
```
