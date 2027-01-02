# Changelog

## [5.2.1](https://github.com/butlerx/wetty/compare/v5.2.0...v5.2.1) (2027-01-02)


### Bug Fixes

* **server:** bound the output a browser leaves unread ([86afa47](https://github.com/butlerx/wetty/commit/86afa4748528cde6cacf363c2f1f05b832cc9b6c))
* **server:** refuse a Remote-User header that names no usable account ([e13e413](https://github.com/butlerx/wetty/commit/e13e413a9b9511bc8b7fa449d01833074223f22c))

## [5.2.0](https://github.com/butlerx/wetty/compare/v5.1.1...v5.2.0) (2027-01-02)


### Features

* **auth:** sign in through Tailscale Serve without another proxy ([#799](https://github.com/butlerx/wetty/issues/799)) ([1589a83](https://github.com/butlerx/wetty/commit/1589a83fe50bf5b3ad7b2111945fb3bd624c1318))
* **backends:** add built-in SSH, Rex workspaces and proxy sign-in ([#797](https://github.com/butlerx/wetty/issues/797)) ([962ed7b](https://github.com/butlerx/wetty/commit/962ed7b12f0568441cc5b1ec6e4c47abaf501eb0))
* **cli:** run WeTTY without Node.js ([#803](https://github.com/butlerx/wetty/issues/803)) ([02910e9](https://github.com/butlerx/wetty/commit/02910e9a9e0f1838599ede57adbde75be09d6ed5))


### Bug Fixes

* **ci:** build release artifacts from the tagged commit ([15a41ed](https://github.com/butlerx/wetty/commit/15a41ed88e7fb153b6b146ab0e4c051035ecd854))
* **ci:** resolve Docker metadata for pinned release checkouts ([32722c8](https://github.com/butlerx/wetty/commit/32722c818a0260d57d75ff3d408561f9e643b758))
* **cli:** honour null in the config file and bundled or negated flags ([#817](https://github.com/butlerx/wetty/issues/817)) ([0c3301f](https://github.com/butlerx/wetty/commit/0c3301fba3f6a5285f1bc044ef62a0ab43610d2b))
* **server:** load over plain HTTP, and know the host over HTTP/2 ([#818](https://github.com/butlerx/wetty/issues/818)) ([64c1efc](https://github.com/butlerx/wetty/commit/64c1efcda0a1907b006b2b9250b1a91c1c085822))


### Code Improvements

* **client:** build the browser side from Preact components ([#801](https://github.com/butlerx/wetty/issues/801)) ([b5e0f63](https://github.com/butlerx/wetty/commit/b5e0f633dbbc7f36bbee500b3480e8dba94d90fd))

## [5.1.1](https://github.com/butlerx/wetty/compare/v5.1.0...v5.1.1) (2026-12-25)


### Bug Fixes

* **server:** accept same-origin requests with explicit default ports ([826d4c4](https://github.com/butlerx/wetty/commit/826d4c408bdd13b19034f3f90ead9fdf49e71ca7)), refs [#782](https://github.com/butlerx/wetty/issues/782)

## [5.1.0](https://github.com/butlerx/wetty/compare/v5.0.0...v5.1.0) (2026-12-14)


### Features

* ship prebuilt servers for FreeBSD and NetBSD x64 ([c9ef284](https://github.com/butlerx/wetty/commit/c9ef284e752f2dce58682723a0a75fd9dc1a2e8c))

## [5.0.0](https://github.com/butlerx/wetty/compare/v5.0.0-rc.1...v5.0.0) (2026-12-13)


### Features

* **server:** trust this machine's origins when none are configured ([d377396](https://github.com/butlerx/wetty/commit/d377396773c27db781484e8695c07eae06997dab))


### CI/CD

* release 5.0.0 as the stable version ([7b00e36](https://github.com/butlerx/wetty/commit/7b00e3652aaafef58c56b4a3ad3409106e91883c))

## [5.0.0-rc.1](https://github.com/butlerx/wetty/compare/v4.2.1...v5.0.0-rc.1) (2026-12-13)


### ⚠ BREAKING CHANGES

* **server:** move the server to Rust as a native addon ([#760](https://github.com/butlerx/wetty/issues/760))

### Features

* **server:** let listed origins embed WeTTY in a frame ([4f6815c](https://github.com/butlerx/wetty/commit/4f6815ca8d9046dec7f9a09472e2ecf1bc186a2f))
* **server:** move the server to Rust as a native addon ([#760](https://github.com/butlerx/wetty/issues/760)) ([6e2953d](https://github.com/butlerx/wetty/commit/6e2953d4f1ca668148ab09fe6f52d3f665310598))
* **server:** trace requests with OpenTelemetry, exporting when configured ([30366a9](https://github.com/butlerx/wetty/commit/30366a956ad15d81d4eecc85e314bfe09bc64cc2))


### Bug Fixes

* read the ssh user from the page, not the WebSocket's Referer ([67c3285](https://github.com/butlerx/wetty/commit/67c328501f6bdf1500e4cc3500e81553a373774e))
* **server:** don't crash when env is not GNU coreutils ([#746](https://github.com/butlerx/wetty/issues/746)) ([456a0e3](https://github.com/butlerx/wetty/commit/456a0e31d425d02e57bcc82972eb7d8ebae834fb))
* **server:** refuse a port another process holds on loopback ([ceaed7c](https://github.com/butlerx/wetty/commit/ceaed7cec04ab8a15f102ad5b1223fa45b1f4aa7))


### Documentation

* add missing contributors ([38e9419](https://github.com/butlerx/wetty/commit/38e941925df2e201ea75189e614233982c5d0c9c))
* update the prerequisites for the prebuilt Rust server ([0bb84ba](https://github.com/butlerx/wetty/commit/0bb84ba675b907eec63b2afe2794c6b7c27a22bf))


### CI/CD

* release 5.0.0-rc.1 to npm next and keep Docker latest stable ([8d083b7](https://github.com/butlerx/wetty/commit/8d083b7b0c8d2de481e7227064dceef5a5cd832b))
