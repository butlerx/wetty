//! Visits signed in through a proxy on a Unix socket, for tests.

use http::header::AUTHORIZATION;
use http::{HeaderMap, HeaderName};

use super::{AuthService, Authorized, LoginResult, PROXY_IDENTITY_HEADER};
use crate::config::auth::{AuthConfig, AuthMode, ProxyPeers};

/// A visit signed in as `username`, through a proxy on a Unix socket.
pub(crate) fn signed_in(username: &str) -> Authorized {
    let service = service();
    let login = service.login(&named(username), None).expect("signed in");
    service
        .authorize(&bearer(&login.token))
        .expect("authorized")
}

/// Behind a proxy on a Unix socket.
pub(super) fn service() -> AuthService {
    with_config(AuthConfig::default())
}

pub(super) fn with_config(config: AuthConfig) -> AuthService {
    AuthService::new(AuthConfig {
        mode: AuthMode::Proxy,
        proxy_peers: ProxyPeers::UnixSocket,
        ..config
    })
}

/// What the proxy sends for `user`.
pub(super) fn named(user: &str) -> HeaderMap {
    HeaderMap::from_iter([(
        HeaderName::from_static(PROXY_IDENTITY_HEADER),
        user.parse().expect("header value"),
    )])
}

pub(super) fn login(service: &AuthService) -> LoginResult {
    service.login(&named("alice"), None).expect("signed in")
}

pub(super) fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        format!("Bearer {token}").parse().expect("token header"),
    );
    headers
}
