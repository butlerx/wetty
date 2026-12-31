## Run WeTTY behind nginx or apache

As said earlier you can use a proxy to add https to WeTTY.

**Note** that if your proxy is configured for https you should run WeTTY without SSL

If your proxy uses a base path other than `/`, specify the path with the `--base` flag, or the `BASE` environment
variable.

The following confs assume you want to serve WeTTY on the url `example.com/wetty` and are running WeTTY with
`--base /wetty` on the same server.

Put the following configuration in apache's conf:

```apacheconf
RewriteEngine On
RewriteCond %{HTTP:Upgrade} websocket [NC]
RewriteRule ^/wetty/ws$ ws://localhost:3000/wetty/ws [P,L]

<LocationMatch ^/wetty(.*)>
  DirectorySlash On
  Require all granted
  ProxyPassMatch http://127.0.0.1:3000
  ProxyPassReverse /wetty/
</LocationMatch>

# Don't buffer the server-sent events fallback.
<Location /wetty/events>
  SetEnv proxy-sendchunked 1
  SetEnv no-gzip 1
</Location>
```

## SAML2 integration to auth users

For the rules every sign-in proxy must follow, and examples with other sign-in methods, see
[signing in through a proxy](proxy-auth.md).

This conf is using apache2 (as for nginx, SAML2 integration is not available on the community version, only pro).

Main idea is to propagate the SAML2 validated user identity into the `remote-user` HTTP header. You need to have the
user id returned within the SAML2 NameID matching the username defined on the platform WeTTY is running.

E.g: You can ask the Idp to return a sAMAccountName within the SAML2Response NameID, and provision beforehand those
allowed users on the OS WeTTY is running on.

### SAML2 Metadata generation

SAML2 metadata needs to be generated for this new service on the server and exchanged with the Idp. We will use the
script provided at https://raw.githubusercontent.com/bitsensor/saml-proxy/master/mellon_create_metadata.sh

```
$ mellon_create_metadata.sh urn:https://foo.bar.tlz https://foo.bar.tld/mellon
```

Then we move the generated files over `/etc/apache2/saml2/foo.{xml,key,cert}`.

You need to put here additionally the metadata from your SAML2 provider, named here `idp.xml` and exchange you foo.xml
with it.

### Apache2 conf

```apacheconf
<VirtualHost *:443>
        ServerName foo.bar.tld
        ServerAdmin admin@bar.tld

        SSLEngine on
        SSLCertificateFile      /etc/apache2/ssl/foo.pem
        SSLCertificateKeyFile   /etc/apache2/ssl/foo.key

        RedirectMatch ^/$ /wetty/
        ProxyPass "/wetty" "unix:/run/wetty/wetty.sock|http://localhost/wetty" upgrade=websocket

        <Location / >
                AuthType Mellon
                MellonEnable info

                # this propagates to apache2 (and thus to access log) the proper user id, and not
                # the transient nameid that is taken by default
                # it has no impact on the backend as we propagate identify via remote-user header there
                MellonUser "NameID"

                MellonEndpointPath /mellon/
                MellonSPMetadataFile /etc/apache2/saml2/foo.xml
                MellonSPPrivateKeyFile /etc/apache2/saml2/foo.key
                MellonSPCertFile /etc/apache2/saml2/foo.cert
                MellonIdPMetadataFile /etc/apache2/saml2/idp.xml

                # the identity propagated to WeTTY (as HTTP header 'remote-user: xxxxx')
                # is retrieved from SAMLResponse NameID attribute
                RequestHeader set remote-user %{MELLON_NAMEID}e
        </Location>

        <Location /wetty>
                AuthType Mellon
                MellonEnable auth
                Require valid-user
        </Location>

        # security hazard for switching between users, disabled if remote-user set as recent github commit
        # but not yet published via npm, so we put here a double security belt
        <Location /wetty/ssh/>
            Deny from all
        </Location>
</VirtualHost>
```

### Auto login

If you want to have a seamless login by trusting your IdP for authentication, you can create password-less users on the
WeTTY platform and have them trust an SSH key used by the NodeJS, owned by the dedicated WeTTY OS user.

WeTTY instantiation with proper parameters, especially the SSH private key is done via the following systemd service
`/etc/systemd/system/wetty.service`:

```
[Unit]
Description=WeTTY Web Terminal
After=network.target

[Service]
User=wetty
Type=simple
Group=www-data
RuntimeDirectory=wetty
RuntimeDirectoryMode=0750
UMask=0007
WorkingDirectory=/home/wetty/.node_modules/wetty/
ExecStart=/usr/bin/node . --socket /run/wetty/wetty.sock --auth-mode proxy --allowed-origin https://foo.bar.tld --base /wetty --ssh-key /home/wetty/.ssh/wetty --ssh-auth publickey --force-ssh --title "Foo bar terminal services"
TimeoutStopSec=20
KillMode=mixed
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
```

For your new users to be automatically trusting this SSH key when provisioning, you may add the pubkey to
`/etc/skel/.ssh/authorized_keys`.

### Security precautions

You probably don't want local users to impersonate each other, for that you need to make sure that:

1. WeTTY listens only on a Unix socket: provided by `wetty.service`. It refuses to trust a proxy on a loopback address
2. **Only** the apache2 process can open the socket. Else local users will be able to connect and forge a `remote-user`
   header: provided by the `Group`, `RuntimeDirectoryMode` and `UMask` settings in `wetty.service`
3. Validate your WeTTY version does not allow access to `/wetty/ssh/` else again you will be able to impersonate anyone:
   provided by either:
   1. WeTTY ignores the username in `/wetty/ssh/` for signed-in users when it holds the SSH key itself, as here
   2. apache2 conf as provided in previous section (containing the `<Location /wetty/ssh/>`)
