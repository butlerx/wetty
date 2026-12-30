## Run WeTTY behind nginx

As said earlier you can use Nginx to add https to WeTTY.

**Note** that if your proxy is configured for https you should run WeTTY without SSL

If you configure nginx to use a base path other than `/`, then specify that path with the `--base` flag, or the `BASE`
environment variable.

The following confs assume you want to serve WeTTY on the url `https://example.com/wetty` and are running WeTTY with
`--base /wetty --allowed-origin https://example.com` on the same server. Behind a proxy the allowed origin is required,
and it does not include `/wetty`.

For a more detailed look see the [nginx.conf](https://github.com/butlerx/wetty/blob/main/conf/nginx.template) used for
testing

Put the following configuration in your nginx conf:

```nginx
location ^~ /wetty {
  proxy_pass http://127.0.0.1:3000/wetty;
  proxy_http_version 1.1;
  proxy_set_header Upgrade $http_upgrade;
  proxy_set_header Connection "upgrade";
  proxy_read_timeout 43200000;

  proxy_set_header X-Real-IP $remote_addr;
  proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
  proxy_set_header X-Forwarded-Proto $scheme;
  proxy_set_header Host $http_host;
  proxy_set_header X-NginX-Proxy true;
}
```

**Important:** Use `proxy_set_header Connection "upgrade";` (a literal string), **not**
`proxy_set_header Connection $connection_upgrade;`. The variable form requires a `map` block in your `http` context.
Without that map directive, nginx sends an empty `Connection` header which breaks WebSocket connections and prevents
assets (CSS, JS) from loading correctly.

If you prefer to use the variable form, add the following `map` block inside your `http` block (before your `server`
blocks):

```nginx
map $http_upgrade $connection_upgrade {
  default upgrade;
  ''      close;
}
```

Then you can use `proxy_set_header Connection $connection_upgrade;` in your location block.

The terminal opens a WebSocket at `/wetty/ws`. If something between the browser and nginx blocks WebSockets, the browser
falls back to server-sent events at `/wetty/events`. WeTTY sends `X-Accel-Buffering: no` on that stream, so nginx
doesn't buffer it and no extra configuration is needed. Keep `proxy_read_timeout` long: both connections stay open for
the whole session.

To have nginx sign visitors in, with passwords or OAuth, see [signing in through a proxy](proxy-auth.md#nginx).
