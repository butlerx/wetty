# Running WeTTY on a tailnet

[Tailscale Serve](https://tailscale.com/kb/1312/serve) puts WeTTY on your tailnet with an HTTPS address, and nothing on
the public internet. Pick one:

- **[Tailnet only](#tailnet-only)**: Tailscale decides who can reach WeTTY, then SSH asks for a login as usual. Start
  here.
- **[Sign in with Tailscale](#sign-in-with-tailscale)**: WeTTY also knows which Tailscale user is visiting, and only
  opens a terminal for the ones you list. Use this if WeTTY holds an SSH key or password itself, or uses the
  [Rex backend](backends.md#rex).

Both need Tailscale running on the WeTTY machine, with
[HTTPS certificates](https://tailscale.com/kb/1153/enabling-https) enabled for the tailnet. The examples use
`https://wetty.example.ts.net`: replace it with your machine's name, which `tailscale serve status` shows once Serve is
running. HTTPS certificates are listed in public logs, so the machine's name becomes public, though the machine doesn't.

## Tailnet only

1. Start WeTTY on localhost only. By default it listens on every interface, which would leave it open to the local
   network too:

   ```sh
   wetty --host 127.0.0.1 --allowed-origin https://wetty.example.ts.net
   ```

2. Serve it on the tailnet. `--bg` keeps it running after a reboot:

   ```sh
   sudo tailscale serve --bg http://127.0.0.1:3000
   ```

3. Open `https://wetty.example.ts.net` from a device on the tailnet, then [check it](#check-it).

With Docker, publish the port on localhost only: `-p 127.0.0.1:3000:3000`, not `-p 3000:3000`.

Everyone who can reach the machine on port 443 gets WeTTY's login prompt, so
[limit who that is](#limit-who-can-connect). Don't set `--ssh-key` or `--ssh-pass` here: they would give all of them a
shell without a login.

Use `tailscale serve`, never `tailscale funnel`. Funnel publishes the same address to the whole internet.

### Under a path

Serve removes the path before it passes a request on, so put WeTTY's base path in the target as well:

```sh
wetty --host 127.0.0.1 --base /wetty --allowed-origin https://wetty.example.ts.net
sudo tailscale serve --bg --set-path=/wetty http://127.0.0.1:3000/wetty
```

## Limit who can connect

Tailscale's [access rules](https://tailscale.com/kb/1324/grants) apply to Serve. This grant lets only one group reach
machines tagged `tag:wetty`, on the HTTPS port:

```json
{
  "tagOwners": { "tag:wetty": ["autogroup:admin"] },
  "groups": { "group:ops": ["alice@example.com", "bob@example.com"] },
  "grants": [{ "src": ["group:ops"], "dst": ["tag:wetty"], "ip": ["tcp:443"] }]
}
```

Grants only add access. A new tailnet starts with a rule that lets everyone reach everything, so remove or narrow that
one too.

## Sign in with Tailscale

Serve tells the service behind it who is visiting, in a `Tailscale-User-Login` header such as `alice@example.com`. WeTTY
reads `Remote-User`, so nginx sits between them to translate:

```text
browser → Tailscale Serve → Unix socket → nginx → Unix socket → WeTTY
```

Both hops are Unix sockets because any local user can connect to a localhost port and claim to be anyone. This needs
Linux and Tailscale 1.94 or newer.

1. Run WeTTY on a socket that only nginx can open. This is `/etc/systemd/system/wetty.service`. It needs a `wetty`
   system account; `www-data` is nginx's group on Debian and Ubuntu, and `nginx` on most others:

   ```systemd
   [Unit]
   Description=WeTTY Web Terminal
   After=network.target

   [Service]
   User=wetty
   Group=www-data
   RuntimeDirectory=wetty
   RuntimeDirectoryMode=0750
   UMask=0007
   ExecStart=/usr/bin/env wetty --socket /run/wetty/wetty.sock --auth-mode proxy --allowed-origin https://wetty.example.ts.net
   Restart=always
   RestartSec=2

   [Install]
   WantedBy=multi-user.target
   ```

2. Make a directory that only root can open, for the socket between Serve and nginx. nginx lets every local user connect
   to the sockets it creates, so the directory has to keep them out. Save this as `/etc/tmpfiles.d/wetty-serve.conf`:

   ```text
   d /run/wetty-serve 0700 root root -
   ```

3. Save this as `/etc/nginx/conf.d/wetty.conf`, listing who may sign in and as which user:

   ```nginx
   map $http_tailscale_user_login $wetty_user {
     default           "";
     alice@example.com alice;
     bob@example.com   bob;
   }

   server {
     listen unix:/run/wetty-serve/nginx.sock;

     location / {
       proxy_pass http://unix:/run/wetty/wetty.sock:;
       proxy_http_version 1.1;
       proxy_set_header Remote-User $wetty_user;
       # Serve sends "localhost" to a Unix socket. WeTTY needs the name in the browser.
       proxy_set_header Host wetty.example.ts.net;
       proxy_set_header Upgrade $http_upgrade;
       proxy_set_header Connection "upgrade";
       proxy_read_timeout 12h;
     }

     location = /metrics {
       return 404;
     }
   }
   ```

4. Start everything:

   ```sh
   sudo systemd-tmpfiles --create /etc/tmpfiles.d/wetty-serve.conf
   sudo systemctl daemon-reload
   sudo systemctl enable --now wetty
   sudo nginx -t && sudo systemctl restart nginx
   sudo tailscale serve --bg unix:/run/wetty-serve/nginx.sock
   ```

5. Open `https://wetty.example.ts.net`, then [check it](#check-it).

Someone who isn't in the `map` can load the page but not open a terminal. The same goes for tagged devices and for
Funnel, because Serve sends no name for them. Serve removes any `Tailscale-User-Login` the browser sends itself.

Signing in to WeTTY isn't signing in to SSH: the name becomes the SSH username, and the SSH server still asks for a
password. To skip that, give WeTTY a key, but read [which account it uses](backends.md#ssh) first.

Removing someone from the tailnet doesn't end a WeTTY visit on its own. See
[when access ends](proxy-auth.md#when-access-ends).

## Check it

1. From a device on the tailnet, open the page. The terminal should open.
2. Turn Tailscale off on that device and reload. The page must not load.
3. On the WeTTY machine, run `tailscale serve status`. It must say `tailnet only`, not `Funnel on`.
4. From another machine on the same local network, run `curl http://<local-ip>:3000`. The connection must fail.
5. If you sign in with Tailscale, try it as someone who isn't in the `map`. They must not get a terminal.

## Stop serving

```sh
sudo tailscale serve --https=443 off
```

With `--set-path`, add the same `--set-path` before `off`.

## Troubleshooting

| What you see                                     | Cause and fix                                                                                                         |
| ------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------- |
| The page loads, but the terminal doesn't connect | `--allowed-origin` must be exactly the address in the browser: `https`, the full `.ts.net` name, no path              |
| `404` under a path                               | The path must be in `--base`, in `--set-path` and at the end of the target                                            |
| `502` from Serve                                 | WeTTY or nginx isn't running, or the port or socket in the target is wrong                                            |
| "No trusted identity was provided"               | The visitor isn't in the `map`, or is on a tagged device. WeTTY's log has the [reason](proxy-auth.md#troubleshooting) |
