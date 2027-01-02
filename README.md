# WeTTY = Web + TTY.

<!-- ALL-CONTRIBUTORS-BADGE:START - Do not remove or modify this section -->

[![All Contributors](https://img.shields.io/badge/all_contributors-77-orange.svg?style=flat-square)](#contributors-)
<!-- ALL-CONTRIBUTORS-BADGE:END -->

[![Documentation](https://img.shields.io/badge/documentation-yes-brightgreen.svg)](https://github.com/butlerx/wetty/tree/main/docs)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://github.com/butlerx/wetty/blob/main/LICENSE)

> Terminal access in browser over http/https

![WeTTY](./docs/terminal.png?raw=true)

Terminal over HTTP and https. WeTTY is an alternative to ajaxterm and anyterm but much better than them because WeTTY
uses xterm.js which is a full fledged implementation of terminal emulation written entirely in JavaScript. WeTTY uses
WebSockets rather than Ajax and hence better response time, and falls back to server-sent events behind proxies that
block WebSockets.

## Install

WeTTY is a single program. Download the archive for your platform from the
[latest release](https://github.com/butlerx/wetty/releases/latest) and put `wetty` on your `PATH`. On Linux x64:

```sh
curl -fsSL https://github.com/butlerx/wetty/releases/latest/download/wetty-linux-x64-musl.tar.gz | tar -xz wetty
sudo install wetty /usr/local/bin/
```

| System           | x64                           | arm64                           | armv7                               |
| ---------------- | ----------------------------- | ------------------------------- | ----------------------------------- |
| Linux            | `wetty-linux-x64-musl.tar.gz` | `wetty-linux-arm64-musl.tar.gz` | `wetty-linux-arm-musleabihf.tar.gz` |
| Linux with glibc | `wetty-linux-x64-gnu.tar.gz`  | `wetty-linux-arm64-gnu.tar.gz`  | `wetty-linux-arm-gnueabihf.tar.gz`  |
| macOS            | `wetty-darwin-x64.tar.gz`     | `wetty-darwin-arm64.tar.gz`     |                                     |
| FreeBSD 14+      | `wetty-freebsd-x64.tar.gz`    |                                 |                                     |
| NetBSD           | `wetty-netbsd-x64.tar.gz`     |                                 |                                     |

The first Linux build is static and runs on any distribution. Use the glibc one (2.17 or later) if accounts come from
LDAP or another NSS source. `SHA256SUMS` in the release has the checksums. To update, download it again.

WeTTY starts [local commands](./docs/backends.md#pty) directly. For example, `--backend pty --command 'bash -l'` needs
Bash installed. The default local command uses the system's `login` program.

There is also a [Docker image](#docker-container). On any other platform, such as OpenBSD or the BSDs on arm64,
[build from source](./docs/development.md).

### With npm

Install the npm package to start WeTTY from JavaScript (see the [API docs](./docs/API.md)), or if you prefer npm. Its
`wetty` command is the same, for the same platforms:

```sh
npm -g i wetty
```

It needs node `^22.23.4 || ^24.22.1 || >=26.12.1`: only the Node lines that carry the fix for the Brotli decoder RCE
(CVE-2026-111497). 18, 20, 23 and 25 are EOL and never get it.

## Usage

```sh
$ wetty -h
Terminal access in a browser, over HTTP or HTTPS

Usage: wetty [OPTIONS]

Options:
      --conf <FILE>                     Config file (JSON5) to load
      --ssl-key <FILE>                  Path to the SSL key
      --ssl-cert <FILE>                 Path to the SSL certificate
      --backend <BACKEND>               Terminal backend: a local program, SSH, or a local Rex
                                        workspace. auto (the default) runs login when WeTTY is root
                                        and the SSH host is localhost, and SSH otherwise [possible
                                        values: auto, pty, ssh, rex]
      --rex-ownership-file <FILE>       Private persistent Rex session ownership file
      --rex-shell <SHELL>               Shell that new Rex tabs and panes run, such as /bin/zsh;
                                        each account's own by default
      --auth-mode <AUTH_MODE>           Who signs visitors in before the terminal opens: an
                                        authenticating proxy, or nobody (the default for PTY and
                                        SSH, which have their own login) [possible values: proxy,
                                        disabled]
      --trusted-proxy <IP>...           Actual proxy peer IP permitted to assert identity. Repeat
                                        for more
      --auth-header <HEADER>            Header the proxy names the visitor in, such as
                                        Tailscale-User-Login; Remote-User by default
      --auth-session-timeout <SECONDS>  Absolute visit authentication lifetime in seconds
      --allow-shared-command [<BOOL>]   Let every signed-in user run a custom PTY --command as
                                        WeTTY's own account [possible values: true, false]
      --ssh-host <HOST>                 SSH server host
      --ssh-port <PORT>                 SSH server port
      --ssh-user <USER>                 SSH user
      --ssh-auth <METHODS>              SSH sign-in methods: "password" by default;
                                        "publickey,password" for both
      --ssh-pass <PASSWORD>             SSH password (WeTTY signs in with it, so visitors are not
                                        asked for one)
      --ssh-key <FILE>                  Path to an optional client private key (connection will be
                                        password-less and insecure!)
      --ssh-config <FILE>               Alternative ssh configuration file; see "-F" in ssh(1)
      --force-ssh [<BOOL>]              Connect through SSH even when running as root [possible
                                        values: true, false]
      --known-hosts <FILE>              Path to the known hosts file
      --allow-remote-hosts [<BOOL>]     Allow the `host` and `port` params in a URL as the SSH
                                        destination [possible values: true, false]
      --allow-remote-command [<BOOL>]   Allow the `command` and `path` params in a URL as the
                                        command and working directory on the SSH host [possible
                                        values: true, false]
      --title <TITLE>                   Window title
  -b, --base <PATH>                     Base path to serve WeTTY under
  -p, --port <PORT>                     Port to listen on; 3000 by default
      --host <HOST>                     Address to listen on; 0.0.0.0 by default
      --socket <FILE>                   Unix socket to listen on instead
  -c, --command <COMMAND>               Local program and arguments or remote SSH command
      --allow-iframe [<BOOL>]           Allow any site to embed WeTTY in an iframe. Same origin only
                                        by default; prefer --frame-ancestor to name the sites
                                        [possible values: true, false]
      --frame-ancestor <ORIGIN>...      An origin allowed to embed WeTTY in an iframe, besides its
                                        own. Repeat for more; also accepts FRAMEANCESTORS
      --allowed-origin <ORIGIN>...      Trusted browser origin allowed to open a terminal; without
                                        one, only this machine (localhost, 127.0.0.1, [::1] on
                                        --port). Repeat for more; also accepts ALLOWEDORIGINS
      --allow-missing-origin [<BOOL>]   Allow terminal connections that have no Origin header, such
                                        as non-browser clients. Also accepts ALLOWMISSINGORIGIN
                                        [possible values: true, false]
      --ping-interval <MS>              Milliseconds between heartbeat pings sent to the client
      --ping-timeout <MS>               Milliseconds to wait for a heartbeat pong before considering
                                        the connection dead. Raise this on high-latency or lossy
                                        links
      --transport <TRANSPORT>           How the browser reaches its terminal: auto tries a
                                        WebSocket, then falls back to server-sent events. Also
                                        accepts TRANSPORT [possible values: auto, websocket, sse]
      --log-level <LEVEL>               Log level: error, warn, info, http, verbose, debug or silly
  -h, --help                            Print help (see more with '--help')
  -V, --version                         Print version
```

Start WeTTY and open `http://localhost:3000` on the same machine:

```sh
wetty
```

You will be prompted to login. Or go to `http://localhost:3000/ssh/<username>` to specify the user beforehand.

Without `--allowed-origin`, only browsers on the same machine can open a terminal. To reach WeTTY from elsewhere, name
the origin users open it from:

```sh
wetty --allowed-origin http://yourserver:3000
```

Behind a reverse proxy, configure the public HTTPS origin, not the internal backend address. Origins never include the
base path. Repeat `--allowed-origin` or set a comma-separated `ALLOWEDORIGINS` list to allow multiple origins.

By default, WeTTY uses the system's `login` program when running as root on localhost. Otherwise it uses its built-in
SSH client, which connects to `localhost` by default. Use `--force-ssh` to select SSH even as root.

If instead you wish to connect to a remote host you can specify the `--ssh-host` option, the SSH port using the
`--ssh-port` option and the SSH user using the `--ssh-user` option.

Check out the [Flags docs](https://butlerx.github.io/wetty/flags) for a full list of flags

### Docker container

To use WeTTY as a docker container, a docker image is available on
[docker hub](https://hub.docker.com/r/wettyoss/wetty). To run this image, use

```sh
docker run --rm -p 3000:3000 wettyoss/wetty --ssh-host=<YOUR-IP>
```

and you will be able to open a ssh session to the host given by `YOUR-IP` under the URL
[http://localhost:3000](http://localhost:3000).

The image has no Node.js. If yours is built on it and needs Node.js, or runs `node ./build/main.js`, use a tag that ends
in `-node`, such as `wettyoss/wetty:latest-node`.

It is recommended to drive WeTTY behind a reverse proxy to have HTTPS security and possibly Let’s Encrypt support.
Popular containers to achieve this are [nginx-proxy](https://github.com/nginx-proxy/nginx-proxy) and
[traefik](https://traefik.io/traefik/). For traefik there is an example compose file, `containers/compose.traefik.yaml`.

## FAQ

Check out the [docs](https://github.com/butlerx/wetty/tree/main/docs)

- [Running as daemon](https://butlerx.github.io/wetty/service)
- [HTTPS Support](https://butlerx.github.io/wetty/https)
  - [Using NGINX](https://butlerx.github.io/wetty/nginx)
  - [Using Apache](https://butlerx.github.io/wetty/apache)
- [Signing In Through a Proxy](https://butlerx.github.io/wetty/proxy-auth)
- [Running on a Tailnet](https://butlerx.github.io/wetty/tailscale)
- [Automatic Login](https://butlerx.github.io/wetty/auto-login)
- [Downloading Files](https://butlerx.github.io/wetty/downloading-files)

### What browsers are supported?

WeTTY supports all browsers that [xterm.js supports](https://github.com/xtermjs/xterm.js#browser-support).

## Author

👤 **Cian Butler <butlerx@notthe.cloud>**

- Mastodon: [@butlerx@mastodon.ie](https://mastodon.ie/@butlerx)
- Github: [@butlerx](https://github.com/butlerx)

## Contributing ✨

Contributions, issues and feature requests are welcome!<br />Feel free to check
[issues page](https://github.com/butlerx/wetty/issues).

Please read the [development docs](https://butlerx.github.io/wetty/development) for installing from source and running
is dev node

Thanks goes to these wonderful people ([emoji key](https://allcontributors.org/docs/en/emoji-key)):

<!-- ALL-CONTRIBUTORS-LIST:START - Do not remove or modify this section -->
<!-- prettier-ignore-start -->
<!-- markdownlint-disable -->
<table>
  <tbody>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="http://cianbutler.ie"><img src="https://avatars1.githubusercontent.com/u/867930?v=4&size=100" width="100px" height="100px" alt="Cian Butler"/><br /><sub><b>Cian Butler</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=butlerx" title="Code">💻</a> <a href="https://github.com/butlerx/WeTTy/commits?author=butlerx" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://about.me/krishnasrinivas"><img src="https://avatars0.githubusercontent.com/u/634494?v=4&size=100" width="100px" height="100px" alt="Krishna Srinivas"/><br /><sub><b>Krishna Srinivas</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=krishnasrinivas" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/acalatrava"><img src="https://avatars1.githubusercontent.com/u/8502129?v=4&size=100" width="100px" height="100px" alt="acalatrava"/><br /><sub><b>acalatrava</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=acalatrava" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Strubbl"><img src="https://avatars3.githubusercontent.com/u/97055?v=4&size=100" width="100px" height="100px" alt="Strubbl"/><br /><sub><b>Strubbl</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Strubbl" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/2sheds"><img src="https://avatars3.githubusercontent.com/u/16163?v=4&size=100" width="100px" height="100px" alt="Oleg Kurapov"/><br /><sub><b>Oleg Kurapov</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=2sheds" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://www.rabchev.com"><img src="https://avatars0.githubusercontent.com/u/1876061?v=4&size=100" width="100px" height="100px" alt="Boyan Rabchev"/><br /><sub><b>Boyan Rabchev</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=rabchev" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/nosemeocurrenada"><img src="https://avatars1.githubusercontent.com/u/3845708?v=4&size=100" width="100px" height="100px" alt="Jimmy"/><br /><sub><b>Jimmy</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=nosemeocurrenada" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="http://www.gerritforge.com"><img src="https://avatars3.githubusercontent.com/u/182893?v=4&size=100" width="100px" height="100px" alt="Luca Milanesio"/><br /><sub><b>Luca Milanesio</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=lucamilanesio" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://anthonyjund.com"><img src="https://avatars3.githubusercontent.com/u/39376331?v=4&size=100" width="100px" height="100px" alt="Anthony Jund"/><br /><sub><b>Anthony Jund</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=antonyjim" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://www.mirtouf.fr"><img src="https://avatars3.githubusercontent.com/u/5165058?v=4&size=100" width="100px" height="100px" alt="mirtouf"/><br /><sub><b>mirtouf</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=mirtouf" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://cor-net.org"><img src="https://avatars1.githubusercontent.com/u/556693?v=4&size=100" width="100px" height="100px" alt="Bertrand Roussel"/><br /><sub><b>Bertrand Roussel</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=CoRfr" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://www.benl.com.au/"><img src="https://avatars0.githubusercontent.com/u/6703966?v=4&size=100" width="100px" height="100px" alt="Ben Letchford"/><br /><sub><b>Ben Letchford</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=benletchford" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/SouraDutta"><img src="https://avatars0.githubusercontent.com/u/33066261?v=4&size=100" width="100px" height="100px" alt="SouraDutta"/><br /><sub><b>SouraDutta</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=SouraDutta" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/koushikmln"><img src="https://avatars3.githubusercontent.com/u/8670988?v=4&size=100" width="100px" height="100px" alt="Koushik M.L.N"/><br /><sub><b>Koushik M.L.N</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=koushikmln" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://imu.li/"><img src="https://avatars3.githubusercontent.com/u/4085046?v=4&size=100" width="100px" height="100px" alt="Imuli"/><br /><sub><b>Imuli</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=imuli" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/perpen"><img src="https://avatars2.githubusercontent.com/u/9963805?v=4&size=100" width="100px" height="100px" alt="perpen"/><br /><sub><b>perpen</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=perpen" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://nathanleclaire.com"><img src="https://avatars3.githubusercontent.com/u/1476820?v=4&size=100" width="100px" height="100px" alt="Nathan LeClaire"/><br /><sub><b>Nathan LeClaire</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=nathanleclaire" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/MiKr13"><img src="https://avatars2.githubusercontent.com/u/34394719?v=4&size=100" width="100px" height="100px" alt="Mihir Kumar"/><br /><sub><b>Mihir Kumar</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=MiKr13" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://redhat.com"><img src="https://avatars0.githubusercontent.com/u/540893?v=4&size=100" width="100px" height="100px" alt="Chris Suszynski"/><br /><sub><b>Chris Suszynski</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=cardil" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://9wd.de"><img src="https://avatars1.githubusercontent.com/u/1257835?v=4&size=100" width="100px" height="100px" alt="Felix Bartels"/><br /><sub><b>Felix Bartels</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=fbartels" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/jarrettgilliam"><img src="https://avatars3.githubusercontent.com/u/5099690?v=4&size=100" width="100px" height="100px" alt="Jarrett Gilliam"/><br /><sub><b>Jarrett Gilliam</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jarrettgilliam" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://harrylee.me"><img src="https://avatars0.githubusercontent.com/u/7056279?v=4&size=100" width="100px" height="100px" alt="Harry Lee"/><br /><sub><b>Harry Lee</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=harryleesan" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://andreask.cs.illinois.edu"><img src="https://avatars3.githubusercontent.com/u/352067?v=4&size=100" width="100px" height="100px" alt="Andreas Klöckner"/><br /><sub><b>Andreas Klöckner</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=inducer" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/DenisKramer"><img src="https://avatars1.githubusercontent.com/u/23534092?v=4&size=100" width="100px" height="100px" alt="DenisKramer"/><br /><sub><b>DenisKramer</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=DenisKramer" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/vamship"><img src="https://avatars0.githubusercontent.com/u/7143376?v=4&size=100" width="100px" height="100px" alt="Vamshi K Ponnapalli"/><br /><sub><b>Vamshi K Ponnapalli</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=vamship" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://tridnguyen.com"><img src="https://avatars1.githubusercontent.com/u/1652595?v=4&size=100" width="100px" height="100px" alt="Tri Nguyen"/><br /><sub><b>Tri Nguyen</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=tnguyen14" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://felix.pojtinger.com/"><img src="https://avatars1.githubusercontent.com/u/28832235?v=4&size=100" width="100px" height="100px" alt="Felix Pojtinger"/><br /><sub><b>Felix Pojtinger</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=pojntfx" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://nealey.github.io/"><img src="https://avatars3.githubusercontent.com/u/423780?v=4&size=100" width="100px" height="100px" alt="Neale Pickett"/><br /><sub><b>Neale Pickett</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=nealey" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://www.matthewpiercey.ml"><img src="https://avatars3.githubusercontent.com/u/22581026?v=4&size=100" width="100px" height="100px" alt="Matthew Piercey"/><br /><sub><b>Matthew Piercey</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=mtpiercey" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/kholbekj"><img src="https://avatars3.githubusercontent.com/u/2786571?v=4&size=100" width="100px" height="100px" alt="Kasper Holbek Jensen"/><br /><sub><b>Kasper Holbek Jensen</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=kholbekj" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://mastodon.technology/@farhan"><img src="https://avatars1.githubusercontent.com/u/10103765?v=4&size=100" width="100px" height="100px" alt="Farhan Khan"/><br /><sub><b>Farhan Khan</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=khanzf" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://www.jurrevriesen.nl"><img src="https://avatars1.githubusercontent.com/u/7419259?v=4&size=100" width="100px" height="100px" alt="Jurre Vriesen"/><br /><sub><b>Jurre Vriesen</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jurruh" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://www.kartar.net/"><img src="https://avatars3.githubusercontent.com/u/4365?v=4&size=100" width="100px" height="100px" alt="James Turnbull"/><br /><sub><b>James Turnbull</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jamtur01" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/deanshub"><img src="https://avatars2.githubusercontent.com/u/2688676?v=4&size=100" width="100px" height="100px" alt="Dean Shub"/><br /><sub><b>Dean Shub</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=deanshub" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/lozbrown"><img src="https://avatars3.githubusercontent.com/u/9961593?v=4&size=100" width="100px" height="100px" alt="lozbrown "/><br /><sub><b>lozbrown </b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=lozbrown" title="Code">💻</a> <a href="#example-lozbrown" title="Examples">💡</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/sergeir82"><img src="https://avatars0.githubusercontent.com/u/5081149?v=4&size=100" width="100px" height="100px" alt="sergeir82"/><br /><sub><b>sergeir82</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=sergeir82" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/kmlucy"><img src="https://avatars1.githubusercontent.com/u/13952475?v=4&size=100" width="100px" height="100px" alt="Kyle Lucy"/><br /><sub><b>Kyle Lucy</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=kmlucy" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/userdocs"><img src="https://avatars1.githubusercontent.com/u/16525024?v=4&size=100" width="100px" height="100px" alt="userdocs"/><br /><sub><b>userdocs</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=userdocs" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://logmein.com/"><img src="https://avatars3.githubusercontent.com/u/1554533?v=4&size=100" width="100px" height="100px" alt="Janos Kasza"/><br /><sub><b>Janos Kasza</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=janoskk" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://grantshandy.xyz/"><img src="https://avatars3.githubusercontent.com/u/45475651?v=4&size=100" width="100px" height="100px" alt="Grant Handy"/><br /><sub><b>Grant Handy</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=DefunctLizard" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/LeszekBlazewski"><img src="https://avatars.githubusercontent.com/u/34927142?v=4&size=100" width="100px" height="100px" alt="Leszek Błażewski"/><br /><sub><b>Leszek Błażewski</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=LeszekBlazewski" title="Code">💻</a> <a href="#platform-LeszekBlazewski" title="Packaging/porting to new platform">📦</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://amankushwaha.dev/"><img src="https://avatars.githubusercontent.com/u/70597017?v=4&size=100" width="100px" height="100px" alt="Aman Kushwaha"/><br /><sub><b>Aman Kushwaha</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Amank-root" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Andrewfeng123"><img src="https://avatars.githubusercontent.com/u/19532712?v=4&size=100" width="100px" height="100px" alt="Andrew Feng"/><br /><sub><b>Andrew Feng</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Andrewfeng123" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Christian7573"><img src="https://avatars.githubusercontent.com/u/11007603?v=4&size=100" width="100px" height="100px" alt="Christian7573"/><br /><sub><b>Christian7573</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Christian7573" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://fs.aignite.pl/"><img src="https://avatars.githubusercontent.com/u/1046777?v=4&size=100" width="100px" height="100px" alt="Flop"/><br /><sub><b>Flop</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Fl0p" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/OmSoft-tech"><img src="https://avatars.githubusercontent.com/u/66173811?v=4&size=100" width="100px" height="100px" alt="OmSoft-tech"/><br /><sub><b>OmSoft-tech</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=OmSoft-tech" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://antoine-roux.tk/"><img src="https://avatars.githubusercontent.com/u/5455181?v=4&size=100" width="100px" height="100px" alt="Antoine"/><br /><sub><b>Antoine</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=RouxAntoine" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://eltantawi.com/"><img src="https://avatars.githubusercontent.com/u/1369523?v=4&size=100" width="100px" height="100px" alt="Mohamed Eltantawi"/><br /><sub><b>Mohamed Eltantawi</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Tantawi" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Warr1024"><img src="https://avatars.githubusercontent.com/u/324806?v=4&size=100" width="100px" height="100px" alt="Warr1024"/><br /><sub><b>Warr1024</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Warr1024" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/amarzot-lowell-instruments"><img src="https://avatars.githubusercontent.com/u/164072979?v=4&size=100" width="100px" height="100px" alt="amarzot-lowell-instruments"/><br /><sub><b>amarzot-lowell-instruments</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=amarzot-lowell-instruments" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/aminzabardast"><img src="https://avatars.githubusercontent.com/u/28408190?v=4&size=100" width="100px" height="100px" alt="Amin Zabardast"/><br /><sub><b>Amin Zabardast</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=aminzabardast" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/gpancot"><img src="https://avatars.githubusercontent.com/u/5301822?v=4&size=100" width="100px" height="100px" alt="gpancot"/><br /><sub><b>gpancot</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=gpancot" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://jaquer.net/"><img src="https://avatars.githubusercontent.com/u/118391?v=4&size=100" width="100px" height="100px" alt="Arturo R."/><br /><sub><b>Arturo R.</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jaquer" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/jerch"><img src="https://avatars.githubusercontent.com/u/6193135?v=4&size=100" width="100px" height="100px" alt="jerch"/><br /><sub><b>jerch</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jerch" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/jk-ethz"><img src="https://avatars.githubusercontent.com/u/80681863?v=4&size=100" width="100px" height="100px" alt="jk-ethz"/><br /><sub><b>jk-ethz</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jk-ethz" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/just-luk"><img src="https://avatars.githubusercontent.com/u/81766276?v=4&size=100" width="100px" height="100px" alt="Luke Griffith"/><br /><sub><b>Luke Griffith</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=just-luk" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/kleinhammer"><img src="https://avatars.githubusercontent.com/u/35087175?v=4&size=100" width="100px" height="100px" alt="David A Klein"/><br /><sub><b>David A Klein</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=kleinhammer" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/kumaranurag00748-byte"><img src="https://avatars.githubusercontent.com/u/229961589?v=4&size=100" width="100px" height="100px" alt="Anurag Kumar"/><br /><sub><b>Anurag Kumar</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=kumaranurag00748-byte" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://micxer.de/blog"><img src="https://avatars.githubusercontent.com/u/661595?v=4&size=100" width="100px" height="100px" alt="Michael Weinrich"/><br /><sub><b>Michael Weinrich</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=micxer" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/pablo-zarate"><img src="https://avatars.githubusercontent.com/u/41599671?v=4&size=100" width="100px" height="100px" alt="pablo-zarate"/><br /><sub><b>pablo-zarate</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=pablo-zarate" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://buckar.ooo/"><img src="https://avatars.githubusercontent.com/u/4873319?v=4&size=100" width="100px" height="100px" alt="Alex Cline"/><br /><sub><b>Alex Cline</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=revarcline" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="http://www.effeffcee.de/"><img src="https://avatars.githubusercontent.com/u/1413751?v=4&size=100" width="100px" height="100px" alt="Sven Fischer"/><br /><sub><b>Sven Fischer</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=svenihoney" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/vilpter"><img src="https://avatars.githubusercontent.com/u/60124194?v=4&size=100" width="100px" height="100px" alt="vilpter"/><br /><sub><b>vilpter</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=vilpter" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/Nils1729"><img src="https://avatars.githubusercontent.com/u/45318774?v=4&size=100" width="100px" height="100px" alt="Nils1729"/><br /><sub><b>Nils1729</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=Nils1729" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://public.monster/~dmytri"><img src="https://avatars.githubusercontent.com/u/3110118?v=4&size=100" width="100px" height="100px" alt="Dmytri Kleiner"/><br /><sub><b>Dmytri Kleiner</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=dmytri" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://magnusson.space/"><img src="https://avatars.githubusercontent.com/u/32957299?v=4&size=100" width="100px" height="100px" alt="Mathias Magnusson"/><br /><sub><b>Mathias Magnusson</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=foodelevator" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/gelim"><img src="https://avatars.githubusercontent.com/u/179122?v=4&size=100" width="100px" height="100px" alt="Mathieu Geli"/><br /><sub><b>Mathieu Geli</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=gelim" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/grantshandy"><img src="https://avatars.githubusercontent.com/u/45475651?v=4&size=100" width="100px" height="100px" alt="Grant Handy"/><br /><sub><b>Grant Handy</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=grantshandy" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/jraylan"><img src="https://avatars.githubusercontent.com/u/23512861?v=4&size=100" width="100px" height="100px" alt="Jefferson Raylan"/><br /><sub><b>Jefferson Raylan</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=jraylan" title="Code">💻</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/sharknoon"><img src="https://avatars.githubusercontent.com/u/16149608?v=4&size=100" width="100px" height="100px" alt="Josua Frank"/><br /><sub><b>Josua Frank</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=sharknoon" title="Code">💻</a></td>
    </tr>
    <tr>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/HarrisonPace"><img src="https://avatars.githubusercontent.com/u/2765052?v=4&size=100" width="100px" height="100px" alt="Harrison Pace"/><br /><sub><b>Harrison Pace</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=HarrisonPace" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://kril.me/"><img src="https://avatars.githubusercontent.com/u/16254153?v=4&size=100" width="100px" height="100px" alt="Taha"/><br /><sub><b>Taha</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=bonellia" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/gamer-1478"><img src="https://avatars.githubusercontent.com/u/74775129?v=4&size=100" width="100px" height="100px" alt="Aayush Garg (He/Him)"/><br /><sub><b>Aayush Garg (He/Him)</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=gamer-1478" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/i81b4u"><img src="https://avatars.githubusercontent.com/u/43496745?v=4&size=100" width="100px" height="100px" alt="i81b4u"/><br /><sub><b>i81b4u</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=i81b4u" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://github.com/shimile"><img src="https://avatars.githubusercontent.com/u/6457849?v=4&size=100" width="100px" height="100px" alt="Shimi"/><br /><sub><b>Shimi</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=shimile" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://tony2guo.github.io/"><img src="https://avatars.githubusercontent.com/u/8079316?v=4&size=100" width="100px" height="100px" alt="Shih-Wei Guo"/><br /><sub><b>Shih-Wei Guo</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=tony2guo" title="Documentation">📖</a></td>
      <td align="center" valign="top" width="14.28%"><a href="https://tpmullan.com/"><img src="https://avatars.githubusercontent.com/u/2078150?v=4&size=100" width="100px" height="100px" alt="Thomas Mullaney"/><br /><sub><b>Thomas Mullaney</b></sub></a><br /><a href="https://github.com/butlerx/WeTTy/commits?author=tpmullan" title="Documentation">📖</a></td>
    </tr>
  </tbody>
</table>

<!-- markdownlint-restore -->
<!-- prettier-ignore-end -->

<!-- ALL-CONTRIBUTORS-LIST:END -->

This project follows the [all-contributors](https://github.com/all-contributors/all-contributors) specification.
Contributions of any kind welcome!

## Show your support

Give a ⭐️ if this project helped you!

## 📝 License

Copyright © 2019 [Cian Butler <butlerx@notthe.cloud>](https://github.com/butlerx).<br /> This project is
[MIT](https://github.com/butlerx/wetty/blob/main/LICENSE) licensed.

---
