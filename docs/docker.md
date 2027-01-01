# Dockerized Version

WeTTY can be run from a container to ssh to a remote host or the host system. This is handy for quick deployments. Just
modify `compose.yaml` for your host and run:

```sh
$ docker compose up -d
```

This will start 2 containers, one will be WeTTY container running ssh client the other will be a container running ssh
server.

Visit <http://localhost:3000/wetty/> in your browser, or <http://wetty.com/wetty/> through the nginx container once
`wetty.com` resolves to your machine.

The default username is `term` and the password is `term`, if you did not modify `SSHHOST`

In the docker version all flags can be accessed as environment variables such as `SSHHOST` or `SSHPORT`.

If you don't want to build the image yourself, remove the `build:` block.

If you wish to use the WeTTY container in prod just modify the WeTTY container to have `SSHHOST` point to the server you
want to ssh to and remove the ssh server container.

## With Node.js

`wettyoss/wetty` holds only the standalone program. The same release is also published with Node.js and the npm package,
under tags that end in `-node`: `latest-node`, or `<version>-node`. Use it if your own image is built on WeTTY's and
needs Node.js, or if you run `node ./build/main.js` yourself. Flags and environment variables are the same in both.
