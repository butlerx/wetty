# Signing in through a proxy

WeTTY can leave signing in to a proxy such as nginx, Apache, Traefik or oauth2-proxy. The proxy checks who the visitor
is and passes the username to WeTTY in a `Remote-User` header.

1. Start WeTTY with `--auth-mode proxy`.
2. Tell it which proxy to trust: listen on a [Unix socket](#same-machine-a-unix-socket), or list the proxy's
   [IP address](#another-machine-or-container-an-ip-address).
3. Set `--allowed-origin` to the address in the visitor's browser, such as `https://example.com`.
4. Configure the proxy with one of the examples below.
5. [Check it](#check-it), above all that a forged `Remote-User` is ignored.

With Tailscale, WeTTY needs no other proxy: see [Running WeTTY on a tailnet](tailscale.md#sign-in-with-tailscale).

Without `--auth-mode proxy`, `Remote-User` only fills in the SSH username. It protects nothing.

## What the proxy must do

- **Sign the visitor in** before `POST /auth/login` reaches WeTTY.
- **Set `Remote-User` itself**, replacing whatever the browser sent. WeTTY refuses a request with two of them.
- **Send a plain username**: at most 256 bytes of printable ASCII, with no spaces around it. It may become the SSH
  username, and it selects the Rex account, so send `alice` rather than `alice@example.com` if that's the account's
  name.
- **Or use the two settings below**, if the proxy can't send that name or that header.
- **Leave `Authorization: Bearer` alone.** WeTTY uses that header for its own token. Don't let the proxy add its own
  `Authorization` header, such as an OAuth access token or the visitor's Basic credentials.
- **Pass WebSocket upgrades** on `/ws`, keep connections open for hours, and keep the browser's `Host` header.

Use HTTPS between the browser and the proxy. The examples leave out the TLS settings.

## Another header, or other names

`--auth-header`, `AUTHHEADER` or `server.auth.header` names the header to read instead of `Remote-User`. The proxy must
replace whatever the browser sent in it. WeTTY doesn't start if the name is set but empty. The rest of this page says
`Remote-User`: read it, in the examples and the check too, as the header you named.

`server.auth.users`, in the config file, turns the names the proxy sends into usernames:

```json5
{
  server: {
    auth: {
      mode: 'proxy',
      header: 'X-Auth-Request-Email',
      users: { 'alice@example.com': 'alice' },
    },
  },
}
```

Once `users` is set, nobody else may sign in, and an empty list lets no one in. Names must match exactly.

## How it works

1. The page sends `POST /auth/login`. This is the only request where WeTTY reads `Remote-User`, or the header you named
   instead.
2. WeTTY answers with a random token, which the page keeps in memory. There is no WeTTY cookie.
3. Every other request carries the token: in `Authorization: Bearer <token>`, or for the WebSocket, as the subprotocol
   `wetty-auth.<token>`.

| Path, after the base path                | What it needs                                                |
| ---------------------------------------- | ------------------------------------------------------------ |
| `/auth/login`                            | `Remote-User`, or the header you named, from a trusted proxy |
| `/ws`                                    | the token, as a subprotocol                                  |
| `/events`, `/input`, `/control`          | the token, as `Bearer`                                       |
| `/backend`, `/workspace`, `/auth/logout` | the token, as `Bearer`                                       |
| the page and its assets, `/ssh/<user>`   | nothing                                                      |
| `/metrics`                               | nothing: restrict it in the proxy                            |

A proxy that signs people in with a cookie can protect every path. With HTTP Basic, the paths that need a token must
skip the proxy's password check, because one `Authorization` header can't carry both. They stay protected: WeTTY refuses
them without a token, and only a signed-in visitor can get one.

### When access ends

- A visit lasts an hour, or as long as `--auth-session-timeout` says (1 to 86400 seconds). Its terminals then close, and
  the visitor can connect again.
- Signing out of WeTTY also makes the browser forget an HTTP Basic password, by sending a wrong one as `signed-out`, so
  the proxy logs one failed sign-in and asks for the password next time. It doesn't end any other kind of sign-in, such
  as an oauth2-proxy session: Sign in then signs the same person straight back in.
- Signing out of the proxy, or disabling the account there, doesn't close terminals that are already open. They last
  until the visit ends, so choose a short timeout if that matters.

## Trusting the proxy

### Same machine: a Unix socket

```sh
wetty --socket /run/wetty/wetty.sock --auth-mode proxy --base /wetty --allowed-origin https://example.com
```

Anyone who can open the socket can claim to be anyone, so let only the proxy's account open it. The systemd unit in
[Apache](apache.md#auto-login) shows the permissions. With sign-in on, WeTTY removes the socket's access for accounts
outside its owner and group, whatever the umask, so give the proxy access through the group. WeTTY refuses to trust
loopback addresses such as `127.0.0.1`, because every local user can connect from them. The Rex backend works only with
a socket.

Some proxies send `Host: localhost` to every Unix socket. With sign-in on, WeTTY then takes the browser's host from
`X-Forwarded-Host`, so such a proxy must set that itself.

### Another machine or container: an IP address

```sh
wetty --auth-mode proxy --trusted-proxy 172.20.0.10 --base /wetty --allowed-origin https://example.com
```

- Give the address the proxy connects from, not the visitor's. `X-Forwarded-For` is ignored.
- With several proxies in a row, that's the last one before WeTTY.
- Ranges such as `172.20.0.0/16` aren't accepted. Repeat `--trusted-proxy` for each address, and give a proxy container
  a fixed one:

```yaml
services:
  wetty:
    image: wettyoss/wetty
    command:
      - --base=/wetty
      - --ssh-host=ssh.example.com
      - --auth-mode=proxy
      - --trusted-proxy=172.20.0.10
      - --allowed-origin=https://example.com
    networks: [web]
  proxy:
    image: nginx
    networks:
      web:
        ipv4_address: 172.20.0.10
networks:
  web:
    ipam:
      config:
        - subnet: 172.20.0.0/24
```

The connection to WeTTY isn't encrypted here, so keep it on a private network.

## nginx

All the examples use the base path `/wetty`. For a Unix socket, replace `http://wetty:3000` with
`http://unix:/run/wetty/wetty.sock:`, keeping the last colon.

Save the shared settings as `/etc/nginx/wetty-proxy.conf`:

```nginx
proxy_http_version 1.1;
proxy_set_header Host $http_host;
proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection "upgrade";
proxy_read_timeout 12h;
```

### HTTP Basic

```nginx
location /wetty {
  auth_basic "WeTTY";
  auth_basic_user_file /etc/nginx/htpasswd;
  include /etc/nginx/wetty-proxy.conf;
  proxy_set_header Remote-User $remote_user;
  proxy_set_header Authorization "";
  proxy_pass http://wetty:3000;
}

# WeTTY checks its own token here.
location ~ ^/wetty/(events|input|control|backend|workspace|auth/logout)(/|$) {
  include /etc/nginx/wetty-proxy.conf;
  proxy_set_header Remote-User "";
  proxy_pass http://wetty:3000;
}

# The token is in the subprotocol. The browser may add its Basic credentials, which WeTTY would refuse.
location = /wetty/ws {
  include /etc/nginx/wetty-proxy.conf;
  proxy_set_header Remote-User "";
  proxy_set_header Authorization "";
  proxy_pass http://wetty:3000;
}
```

Don't write `location ^~ /wetty`: it would stop the second block from matching.

### OAuth or OpenID Connect

`auth_request` asks [oauth2-proxy](#oauth2-proxy) about every request. oauth2-proxy signs in with a cookie, so nothing
has to skip the check.

```nginx
location /oauth2/ {
  proxy_pass http://oauth2-proxy:4180;
  proxy_set_header Host $http_host;
}

location = /oauth2/auth {
  internal;
  proxy_pass http://oauth2-proxy:4180;
  proxy_pass_request_body off;
  proxy_set_header Content-Length "";
  proxy_set_header Host $http_host;
}

location ^~ /wetty {
  auth_request /oauth2/auth;
  auth_request_set $wetty_user $upstream_http_remote_user;
  error_page 401 = @sign_in;
  include /etc/nginx/wetty-proxy.conf;
  proxy_set_header Remote-User $wetty_user;
  proxy_pass http://wetty:3000;
}

# A script calls this one, so answer 401 rather than redirecting to a sign-in page.
location ^~ /wetty/auth/ {
  auth_request /oauth2/auth;
  auth_request_set $wetty_user $upstream_http_remote_user;
  include /etc/nginx/wetty-proxy.conf;
  proxy_set_header Remote-User $wetty_user;
  proxy_pass http://wetty:3000;
}

location @sign_in {
  return 302 /oauth2/start?rd=$scheme://$http_host$request_uri;
}
```

For another service with an `auth_request` endpoint, change the address and the `$upstream_http_…` variable to the
header it answers with: `$upstream_http_x_auth_request_user` reads `X-Auth-Request-User`.

## Apache

This needs Apache 2.4.47 or newer with `mod_proxy_http`, `mod_proxy_wstunnel`, `mod_headers` and the modules for the
chosen sign-in. For a TCP address, use `ProxyPass "/wetty" "http://wetty:3000/wetty" upgrade=websocket`.

### HTTP Basic

```apacheconf
ProxyPreserveHost On
ProxyTimeout 43200
ProxyPass "/wetty" "unix:/run/wetty/wetty.sock|http://localhost/wetty" upgrade=websocket

<Location "/wetty">
  AuthType Basic
  AuthName "WeTTY"
  AuthUserFile /etc/apache2/htpasswd
  Require valid-user
  RequestHeader set Remote-User "expr=%{REMOTE_USER}"
</Location>

# WeTTY checks its own token here.
<LocationMatch "^/wetty/(ws|events|input|control|backend|workspace|auth/logout)(/|$)">
  Require all granted
  RequestHeader unset Remote-User
</LocationMatch>

# The token is in the subprotocol. The browser may add its Basic credentials, which WeTTY would refuse.
<Location "/wetty/ws">
  RequestHeader unset Authorization
</Location>
```

### OpenID Connect or SAML

Modules that sign in with a cookie need only the `ProxyPass` lines and the first `<Location>`, with their own
`AuthType`. For OpenID Connect with [mod_auth_openidc](https://github.com/OpenIDC/mod_auth_openidc):

```apacheconf
OIDCRemoteUserClaim preferred_username

<Location "/wetty">
  AuthType openid-connect
  Require valid-user
  RequestHeader set Remote-User "expr=%{REMOTE_USER}"
</Location>
```

For SAML, see [the mod_auth_mellon example](apache.md#saml2-integration-to-auth-users).

## Traefik

These are [file provider](https://doc.traefik.io/traefik/providers/file/) settings. The same options work as container
labels.

### HTTP Basic

```yaml
http:
  routers:
    wetty:
      rule: PathPrefix(`/wetty`)
      middlewares: [wetty-login]
      service: wetty
    # WeTTY checks its own token here.
    wetty-token:
      rule: PathRegexp(`^/wetty/(events|input|control|backend|workspace|auth/logout)(/|$)`)
      priority: 1000
      service: wetty
    # The browser may add its Basic credentials, which WeTTY would refuse.
    wetty-ws:
      rule: Path(`/wetty/ws`)
      priority: 1000
      middlewares: [wetty-no-basic]
      service: wetty
  middlewares:
    wetty-login:
      basicAuth:
        usersFile: /etc/traefik/htpasswd
        headerField: Remote-User
        removeHeader: true
    wetty-no-basic:
      headers:
        customRequestHeaders:
          Authorization: ''
  services:
    wetty:
      loadBalancer:
        servers:
          - url: http://wetty:3000
```

### OAuth or OpenID Connect

`forwardAuth` copies the headers in `authResponseHeaders` from the sign-in service, replacing any the browser sent. It
can't rename them, so the service has to answer with `Remote-User` itself. The [oauth2-proxy](#oauth2-proxy)
configuration below does.

```yaml
http:
  routers:
    wetty:
      rule: PathPrefix(`/wetty`)
      middlewares: [wetty-oauth]
      service: wetty
    oauth2-proxy:
      rule: PathPrefix(`/oauth2/`)
      service: oauth2-proxy
  middlewares:
    wetty-oauth:
      forwardAuth:
        address: http://oauth2-proxy:4180/
        authResponseHeaders: [Remote-User]
  services:
    wetty:
      loadBalancer:
        servers:
          - url: http://wetty:3000
    oauth2-proxy:
      loadBalancer:
        servers:
          - url: http://oauth2-proxy:4180
```

## oauth2-proxy

[oauth2-proxy](https://oauth2-proxy.github.io/oauth2-proxy/) signs people in with an OAuth or OpenID Connect provider.
Its usual flags can't name the header `Remote-User`, and by default they add an `Authorization` header that WeTTY
refuses. Use its [alpha configuration](https://oauth2-proxy.github.io/oauth2-proxy/configuration/alpha-config) instead:

```yaml
server:
  BindAddress: 0.0.0.0:4180
providers:
  - id: example
    provider: oidc
    clientID: wetty
    clientSecret: change-me
    oidcConfig:
      issuerURL: https://id.example.com
      emailClaim: email
      audienceClaims: [aud]
upstreamConfig:
  upstreams:
    - id: signed-in
      path: /
      static: true
      staticCode: 202
injectResponseHeaders:
  - name: Remote-User
    values:
      - claim: preferred_username
```

Start it with `--alpha-config=<file>`, `--reverse-proxy`, `--cookie-secret` and `--email-domain`. It decides who may
sign in, so replace `--email-domain='*'`, which lets in everyone with an account at the provider.

`claim` picks the username. Check that people can't choose or change it themselves at your provider, because WeTTY
trusts whatever it says.

### Without another proxy

oauth2-proxy can also stand directly in front of WeTTY. Replace `upstreamConfig` and `injectResponseHeaders` with:

```yaml
upstreamConfig:
  upstreams:
    - id: wetty
      path: /
      uri: http://wetty:3000
injectRequestHeaders:
  - name: Remote-User
    values:
      - claim: preferred_username
```

Then list oauth2-proxy's own address in `--trusted-proxy`.

## Check it

1. Open the page and sign in. The terminal should open.
2. Send a forged name without signing in. Any answer containing a `token` means the proxy lets it through:

   ```sh
   curl -i -X POST -H 'Origin: https://example.com' -H 'Remote-User: root' https://example.com/wetty/auth/login
   ```

3. Do it again signed in, with `-u alice` or the proxy's cookie. The answer must name you, not `root`.
4. Send the first request straight to WeTTY from a machine that isn't the proxy. The answer must be `401`.

## Troubleshooting

WeTTY's log says why it refused a sign-in: look for `refused a sign-in` and its `reason`. The browser is never told.

| What you see                                       | Cause and fix                                                                                                                                                                   |
| -------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| "No trusted identity was provided"                 | `Remote-User`, or the header you named, is missing, repeated or not a valid name, the name isn't in `users`, or the proxy isn't trusted. Check the address in `--trusted-proxy` |
| The page signs in, then asks to connect again      | Something changes `Authorization`. With HTTP Basic, let the token paths skip the password check; with OAuth, stop the proxy sending its own token                               |
| `403` with `origin-not-allowed`                    | Add the address in the browser to `--allowed-origin`                                                                                                                            |
| WeTTY won't start: "cannot trust loopback address" | Use `--socket`                                                                                                                                                                  |
| The terminal closes after an hour                  | The visit ended. Raise `--auth-session-timeout`                                                                                                                                 |
