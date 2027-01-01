# HTTPS

Always use HTTPS especially with a terminal to your server. You can add HTTPS by either using WeTTY behind a proxy or
directly.

See docs for [NGinX](./nginx.md) and [Apache](./apache.md) for running behind a proxy. To keep WeTTY off the public
internet, use [Tailscale](./tailscale.md), which also handles the certificate.

To run WeTTY directly with SSL use both the `--ssl-key` and `--ssl-cert` flags and pass them the path too your cert and
key as follows:

```bash
wetty --ssl-key key.pem --ssl-cert cert.pem --allowed-origin https://yourserver:3000
```

If you don't have SSL certificates from a CA you can create a self signed certificate using this command:

```bash
openssl req -x509 -newkey rsa:2048 -keyout key.pem -out cert.pem -days 30000 -nodes
```

## Strict-Transport-Security

This header tells browsers to use only HTTPS for your site. WeTTY sends it only when it serves HTTPS itself, with
`--ssl-key` and `--ssl-cert`. Versions 5.1.1 and older also sent it behind a proxy. To keep that, add it in the proxy's
HTTPS server:

| Proxy                      | Setting                                                                              |
| -------------------------- | ------------------------------------------------------------------------------------ |
| nginx                      | `add_header Strict-Transport-Security "max-age=31536000; includeSubDomains" always;` |
| Apache, with `mod_headers` | `Header always set Strict-Transport-Security "max-age=31536000; includeSubDomains"`  |

These are the values WeTTY sends. Browsers remember them for a year, and `includeSubDomains` covers every subdomain of
the host, so leave it out if any of them still needs plain HTTP.
