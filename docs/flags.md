# Flags

WeTTY can be run with the `--help` flag to get a full list of flags.

## Server Port

WeTTY runs on port `3000` by default. You can change the default port by starting with the `--port` or `-p` flag.

## Server Host

By default WeTTY listens on `0.0.0.0` (all interfaces). You can change this with the `--host` flag, for example
`--host 127.0.0.1` to only listen on localhost.

## Unix Socket

Instead of listening on a TCP port, WeTTY can listen on a unix socket using the `--socket` flag. This is mutually
exclusive with `--host` and `--port`.

## SSH Host

If WeTTY is run as root while the host is set as the local machine it will use the `login` binary rather than ssh. If no
host is specified it will use `localhost` as the ssh host.

If instead you wish to connect to a remote host you can specify the host with the `--ssh-host` flag and pass the IP or
DNS address of the host you want to connect to.

## Default User

You can specify the default user used to ssh to a host using the `--ssh-user`. This user can be overridden by going to
`http://yourserver:3000/ssh/<username>`, unless WeTTY signs in to SSH with its own key, password or agent: a signed-in
user can't then pick another account. If this is left blank, the username they signed in to WeTTY with is used; without
sign-in, users are prompted for one when they connect.

## SSH Port

By default WeTTY will try to ssh to port `22`, if your host uses an alternative ssh port this can be specified with the
flag `--ssh-port`.

## WeTTY URL

If you'd prefer an HTTP base prefix other than `/`, you can specify that with `--base`.

## Allowed WebSocket Origins

Name every browser origin users open WeTTY from with `--allowed-origin`, `ALLOWEDORIGINS`, or `server.allowedOrigins` in
the config file.

```sh
wetty --allowed-origin http://yourserver:3000
# Behind an HTTPS reverse proxy:
wetty --allowed-origin https://terminal.example.com
```

With none configured, WeTTY trusts only this machine on its port: `http://localhost:3000`, `http://127.0.0.1:3000` and
`http://[::1]:3000` for the default port (`https` with `--ssl-key`), and logs a warning at startup. A page on another
site, including one that rebinds its DNS name to `127.0.0.1`, still sends its own origin and is refused. Listening on a
Unix socket or port `0` has no origin to infer, so WeTTY refuses to start without one.

Repeat the flag to allow multiple origins. The `ALLOWEDORIGINS` environment variable accepts a comma-separated list.
Each entry must be a complete HTTP(S) origin (scheme, hostname and optional port), without credentials, paths, query
strings, fragments or wildcards. The base path is not part of the origin.

Only configured (or, with none, loopback) origins are trusted. Matching request `Host` and `Origin` headers does not
grant access, and forwarded headers never add trusted origins. Reverse proxies should preserve the browser-facing `Host`
header; the one exception is a sign-in proxy that sends `localhost`
[to a Unix socket](proxy-auth.md#same-machine-a-unix-socket).

#### Same-origin requests without an Origin header

Browsers leave `Origin` out of some requests a page makes to its own server, such as opening the event stream. By
default, WeTTY accepts a request without `Origin` in only two cases:

| The request has                                                                  | `Host` must match                           | Used by                                              |
| -------------------------------------------------------------------------------- | ------------------------------------------- | ---------------------------------------------------- |
| `Sec-Fetch-Site: same-origin`                                                    | A configured `http://` or `https://` origin | Pages on HTTPS or localhost                          |
| No `Sec-Fetch-Site`, but the `X-WeTTY-Client` header that WeTTY's own page sends | A configured `http://` origin               | Pages on plain HTTP elsewhere, such as a LAN address |

The second case never applies when WeTTY serves HTTPS itself, or when a proxy sends `X-Forwarded-Proto: https`. Any
other value of `Sec-Fetch-Site` is refused. A proxy that rewrites `Host` to an internal backend name breaks both cases.

### Allow connections without an Origin header

Non-browser clients such as CLI tools and scripts may not send an `Origin` header or browser Fetch Metadata. By default
WeTTY rejects these requests.

To allow them, use `--allow-missing-origin`:

```sh
wetty --allowed-origin http://localhost:3000 --allow-missing-origin
```

The `ALLOWMISSINGORIGIN=true` environment variable has the same effect.

> **Warning:** This opt-in bypasses origin protection for requests that omit `Origin`, including the missing-Origin
> DNS-rebinding defense. Use it only behind an independently authenticated, host-validating proxy. An explicit origin
> allowlist is still required at startup. Supplied untrusted, malformed or `null` origins remain rejected.

## Allow Remote Hosts

By default WeTTY does not allow the `host` and `port` URL parameters to be used as the SSH destination. To enable this,
use the `--allow-remote-hosts` flag.

WeTTY never sends its own `--ssh-pass` to a host or port chosen this way. The visitor is asked for a password instead.

## Allow Remote Command

By default WeTTY does not allow the `command` and `path` URL parameters to specify the command and working directory on
the SSH host. To enable this, use the `--allow-remote-command` flag.

## Embedding in an iframe

By default only WeTTY's own origin may embed it in a frame (`Content-Security-Policy: frame-ancestors 'self'` and
`X-Frame-Options: SAMEORIGIN`). To embed it in another site, name that site's origin:

```sh
wetty --allowed-origin https://wetty.example.com --frame-ancestor https://portal.example.com
```

Repeat `--frame-ancestor` for more origins, or set a comma-separated `FRAMEANCESTORS` list. `--allow-iframe` lets any
site embed WeTTY; prefer naming the sites, since a page that frames WeTTY can try to trick users into typing into it.

## Transport

The browser reaches its terminal over a WebSocket at `${base}/ws`. Some corporate proxies block WebSockets, so by
default (`--transport auto`) the browser gives the WebSocket 3 seconds to open, then falls back to server-sent events: a
stream at `${base}/events` for output, and POSTs to `${base}/input` and `${base}/control` for keystrokes and resizes.

- `--transport websocket` uses only the WebSocket.
- `--transport sse` skips the WebSocket and always uses the event stream.

Also accepts the `TRANSPORT` environment variable, or `server.transport` in the config file.

A proxy in front of WeTTY should pass WebSocket upgrades on `${base}/ws`, and not buffer `${base}/events`. WeTTY sends
`X-Accel-Buffering: no` and `Cache-Control: no-cache, no-transform` on the stream, which nginx and most CDNs honour.

## Ping Interval / Timeout

A WebSocket is kept alive with a heartbeat: the server pings the client every `--ping-interval` milliseconds (default
`3000`) and drops it if nothing comes back within `--ping-timeout` milliseconds (default `7000`) after that. The event
stream sends a keepalive comment every `--ping-interval` milliseconds.

On a high-latency or lossy network path, a single delayed pong can exceed the 7 second timeout and force a reconnect
even though the connection is otherwise healthy. If you see frequent disconnects, try raising both, e.g.
`--ping-interval 25000 --ping-timeout 20000`.

Both flags also accept the `PINGINTERVAL` and `PINGTIMEOUT` environment variables.

## Prometheus Metrics

The unauthenticated metrics endpoint is `${base}/metrics` (`/metrics` with the default base). Restrict access at your
reverse proxy if it exposes operational data you do not want to make public.

Metrics follow OpenTelemetry's semantic conventions, with Prometheus naming:

| Metric                                   | Type      | What it is                                     |
| ---------------------------------------- | --------- | ---------------------------------------------- |
| `wetty_connections`                      | gauge     | open terminal sessions                         |
| `http_server_requests_total`             | counter   | HTTP requests                                  |
| `http_server_request_duration_seconds`   | histogram | time to the end of the response body           |
| `http_server_time_to_first_byte_seconds` | histogram | time to the response headers                   |
| `http_server_request_body_size_bytes`    | histogram | request body size                              |
| `http_server_response_body_size_bytes`   | histogram | response body size                             |
| `http_server_active_requests`            | gauge     | requests in progress                           |
| `process_*`, `tokio_runtime_*`           | various   | CPU, memory, file descriptors, runtime threads |

HTTP metrics are labelled with `http_request_method`, `http_response_status_code`, `url_scheme`,
`network_protocol_version`, and `http_route` when a route matched: the terminal page, `/ssh/{user}`, or `/metrics`,
prefixed by the configured base. Usernames, asset names, unknown paths and query strings are never labels.

WeTTY 5 renamed these metrics. `http_requests_total`, `http_request_duration_seconds`, `http_request_length_bytes`,
`http_response_length_bytes` and the `nodejs_*` metrics are gone; update dashboards to the names above.
`wetty_connections` is unchanged.

## Tracing

Every request gets an OpenTelemetry span. WeTTY continues the trace when a proxy in front of it sends a W3C
`traceparent` header, and returns a `traceparent` on every response, so a request can be found in your tracing backend.

Spans stay in the process unless you configure an exporter with the standard OpenTelemetry environment variables. WeTTY
exports over OTLP/HTTP (protobuf):

| Variable                                                              | Effect                                                   |
| --------------------------------------------------------------------- | -------------------------------------------------------- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` or `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | Turns exporting on, e.g. `http://collector:4318`         |
| `OTEL_EXPORTER_OTLP_HEADERS`                                          | Headers for the collector, e.g. `authorization=Bearer …` |
| `OTEL_SERVICE_NAME`                                                   | The `service.name` on spans; `wetty` by default          |
| `OTEL_TRACES_EXPORTER=otlp`                                           | Exports to the default endpoint, `http://localhost:4318` |
| `OTEL_TRACES_EXPORTER=none` or `OTEL_SDK_DISABLED=true`               | Turns exporting off                                      |

gRPC isn't built in: point WeTTY at a collector's HTTP port (4318).

## Log Level

You can set the log level of the WeTTY server using the `--log-level` flag. Accepts standard log levels (e.g. `debug`,
`http`, `info`, `warn`, `error`).
