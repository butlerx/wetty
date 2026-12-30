//! Visits signed in through a trusted proxy, and their leases.

use super::*;
use http::header::COOKIE;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

/// Behind a proxy on a Unix socket.
fn service() -> AuthService {
    with_config(AuthConfig::default())
}

fn with_config(config: AuthConfig) -> AuthService {
    AuthService::new(AuthConfig {
        mode: AuthMode::Proxy,
        proxy_peers: ProxyPeers::UnixSocket,
        ..config
    })
}

fn named(user: &'static str) -> HeaderMap {
    HeaderMap::from_iter([(
        http::HeaderName::from_static(PROXY_IDENTITY_HEADER),
        HeaderValue::from_static(user),
    )])
}

fn login(service: &AuthService) -> LoginResult {
    service.login(&named("alice"), None).expect("signed in")
}

fn bearer(token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTHORIZATION,
        format!("Bearer {token}").parse().expect("token header"),
    );
    headers
}

fn peer(ip: Ipv4Addr, port: u16) -> SocketAddr {
    SocketAddr::from((ip, port))
}

#[tokio::test]
async fn fresh_tokens_share_a_canonical_identity_across_panes_and_reconnects() {
    let service = service();
    let first = login(&service);
    let second = login(&service);
    assert!(valid_token(&first.token));
    assert!(valid_token(&second.token));
    assert_ne!(first.token, second.token);
    assert_eq!(first.username, "alice");
    assert_eq!(first.expires_in, 3600);
    let headers = bearer(&first.token);
    for _ in 0..4 {
        let authorized = service
            .clone()
            .authorize(&headers, None)
            .expect("issued token");
        assert_eq!(authorized.identity().username, "alice");
    }
    let mut websocket = HeaderMap::new();
    websocket.insert(
        SEC_WEBSOCKET_PROTOCOL,
        format!("terminal, wetty-auth.{}", first.token)
            .parse()
            .expect("protocol header"),
    );
    assert_eq!(
        service
            .authorize(&websocket, None)
            .expect("WebSocket token")
            .identity()
            .username,
        first.username
    );
}

#[tokio::test]
async fn debug_never_exposes_a_token_or_credentials() {
    let service = service();
    let result = login(&service);
    let authorized = service
        .authorize(&bearer(&result.token), None)
        .expect("authorized");
    for debug in [
        format!("{result:?}"),
        format!("{authorized:?}"),
        format!("{service:?}"),
    ] {
        assert!(!debug.contains(&result.token));
    }
    assert!(format!("{result:?}").contains("[REDACTED]"));
    assert!(format!("{authorized:?}").contains("[REDACTED]"));
    let serialized = serde_json::to_value(&result).expect("login serializes");
    assert_eq!(serialized["token"], result.token);
    assert_eq!(serialized["username"], result.username);
    assert_eq!(serialized["expires_in"], 3600);
}

#[tokio::test]
async fn logout_wakes_every_clone_and_does_not_revoke_other_visits() {
    let service = service();
    let first = login(&service);
    let second = login(&service);
    let headers = bearer(&first.token);
    let a = service.authorize(&headers, None).expect("authorized");
    let b = a.clone();
    let waiting = tokio::spawn(async move {
        tokio::join!(a.expired(), b.expired());
    });
    tokio::task::yield_now().await;
    service.clone().revoke(&headers).expect("logout");
    tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .expect("revocation wakes transports")
        .expect("wait task");
    assert_eq!(
        service.authorize(&headers, None).expect_err("revoked"),
        AuthError::Unauthorized
    );
    assert_eq!(service.revoke(&headers), Err(AuthError::Unauthorized));
    assert!(service.authorize(&bearer(&second.token), None).is_ok());
}

#[tokio::test]
async fn absolute_ttl_is_not_extended_by_authorization_or_cloning() {
    let service = with_config(AuthConfig {
        session_timeout: Duration::from_millis(500),
        ..AuthConfig::default()
    });
    let result = login(&service);
    let headers = bearer(&result.token);
    let a = service.authorize(&headers, None).expect("authorized");
    let b = service
        .authorize(&headers, None)
        .expect("still within lease");
    assert_eq!(a.lease.expires_at, b.lease.expires_at);
    tokio::time::timeout(Duration::from_secs(2), a.expired())
        .await
        .expect("open lease expires");
    tokio::time::timeout(Duration::from_millis(1), b.expired())
        .await
        .expect("reconnected lease expires");
    assert_eq!(
        service.authorize(&headers, None).expect_err("expired"),
        AuthError::Unauthorized
    );
    assert!(service.inner.sessions.lock().expect("sessions").is_empty());
}

#[tokio::test]
async fn dropping_the_service_expires_outstanding_leases() {
    let service = service();
    let result = login(&service);
    let authorized = service
        .authorize(&bearer(&result.token), None)
        .expect("authorized");
    drop(service);
    tokio::time::timeout(Duration::from_secs(1), authorized.expired())
        .await
        .expect("service ended");
}

#[tokio::test]
async fn proxy_trust_uses_only_the_actual_configured_peer() {
    let trusted = Ipv4Addr::new(10, 1, 2, 3);
    let untrusted = Ipv4Addr::new(10, 9, 8, 7);
    let service = AuthService::new(AuthConfig {
        mode: AuthMode::Proxy,
        trusted_proxies: vec![trusted.into()],
        ..AuthConfig::default()
    });
    let mut headers = HeaderMap::new();
    headers.insert(
        PROXY_IDENTITY_HEADER,
        HeaderValue::from_static("proxy-alice"),
    );
    headers.insert("x-forwarded-for", HeaderValue::from_static("10.1.2.3"));
    for socket in [None, Some(peer(untrusted, 42))] {
        assert_eq!(
            service.login(&headers, socket).expect_err("forged proxy"),
            AuthError::Unauthorized
        );
    }
    assert_eq!(
        service
            .authorize(&headers, Some(peer(trusted, 42)))
            .expect_err("identity headers cannot authorize"),
        AuthError::Unauthorized
    );
    let result = service
        .login(&headers, Some(peer(trusted, 42)))
        .expect("trusted proxy");
    assert_eq!(result.username, "proxy-alice");
    assert_eq!(
        service
            .authorize(&bearer(&result.token), None)
            .expect("own issued token")
            .identity()
            .username,
        "proxy-alice"
    );
}

#[tokio::test]
async fn loopback_peers_never_assert_an_identity_but_a_unix_listener_may() {
    let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped();
    let loopback = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V6(mapped),
    ];
    let headers = HeaderMap::from_iter([(
        http::HeaderName::from_static(PROXY_IDENTITY_HEADER),
        HeaderValue::from_static("root"),
    )]);
    let tcp = AuthService::new(AuthConfig {
        mode: AuthMode::Proxy,
        trusted_proxies: loopback.to_vec(),
        ..AuthConfig::default()
    });
    for ip in loopback {
        assert_eq!(
            tcp.login(&headers, Some(SocketAddr::new(ip, 42)))
                .expect_err("any local user could send this"),
            AuthError::Unauthorized
        );
    }
    let unix = with_config(AuthConfig {
        mode: AuthMode::Proxy,
        proxy_peers: ProxyPeers::UnixSocket,
        ..AuthConfig::default()
    });
    let login = unix
        .login(&headers, None)
        .expect("only the proxy can open the socket");
    assert_eq!(login.username, "root");
}

#[test]
fn header_parser_accepts_only_one_unambiguous_issued_token_format() {
    let token = "a".repeat(64);
    assert_eq!(request_token(&bearer(&token)).expect("bearer"), token);
    let mut lower = bearer(&token);
    lower.insert(
        AUTHORIZATION,
        format!("bearer {token}").parse().expect("header"),
    );
    assert!(request_token(&lower).is_ok());
    for value in [
        "Basic abc".to_owned(),
        "Bearer abc".to_owned(),
        format!("Bearer  {token}"),
        format!("Bearer {token} "),
        format!("Bearer {}", "g".repeat(64)),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, value.parse().expect("header"));
        assert_eq!(request_token(&headers), Err(AuthError::Unauthorized));
    }
    let mut headers = bearer(&token);
    headers.append(
        AUTHORIZATION,
        format!("Bearer {token}").parse().expect("header"),
    );
    assert!(request_token(&headers).is_err());
    let mut headers = bearer(&token);
    headers.insert(
        SEC_WEBSOCKET_PROTOCOL,
        format!("wetty-auth.{token}").parse().expect("header"),
    );
    assert!(request_token(&headers).is_err());
    for protocol in [
        format!("wetty-auth.{token}, wetty-auth.{token}"),
        "wetty-auth.invalid".to_owned(),
        "terminal".to_owned(),
        format!("{}wetty-auth.{token}", "x".repeat(4096)),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(SEC_WEBSOCKET_PROTOCOL, protocol.parse().expect("header"));
        assert!(request_token(&headers).is_err());
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        COOKIE,
        format!("wetty-auth={token}").parse().expect("cookie"),
    );
    assert!(request_token(&headers).is_err());
}

#[test]
fn malformed_or_unknown_tokens_fail_without_logging_or_accepting_user_headers() {
    let service = service();
    assert_eq!(
        service
            .authorize(&HeaderMap::new(), None)
            .expect_err("missing token"),
        AuthError::Unauthorized
    );
    assert_eq!(
        service
            .authorize(&bearer(&"a".repeat(64)), None)
            .expect_err("unknown token"),
        AuthError::Unauthorized
    );
    assert_eq!(
        service.revoke(&bearer(&"a".repeat(64))),
        Err(AuthError::Unauthorized)
    );
}

#[test]
fn token_registry_is_bounded_and_expired_entries_are_cleaned_before_issuance() {
    let service = service();
    let identity = Identity {
        username: "alice".to_owned(),
    };
    {
        let mut sessions = service.inner.sessions.lock().expect("sessions");
        for index in 0..MAX_SESSIONS {
            sessions.insert(
                format!("{index:064x}"),
                Session {
                    identity: identity.clone(),
                    expires_at: Instant::now() + Duration::from_secs(10),
                    revoked: watch::channel(false).0,
                },
            );
        }
    }
    assert_eq!(
        service.issue(identity.clone()).expect_err("full registry"),
        AuthError::Full
    );
    {
        let mut sessions = service.inner.sessions.lock().expect("sessions");
        for session in sessions.values_mut() {
            session.expires_at = Instant::now();
        }
    }
    assert!(service.issue(identity).is_ok());
    assert_eq!(service.inner.sessions.lock().expect("sessions").len(), 1);
}

#[test]
fn errors_have_generic_statuses_and_are_not_cacheable() {
    for (error, status) in [
        (AuthError::Unauthorized, StatusCode::UNAUTHORIZED),
        (AuthError::Full, StatusCode::SERVICE_UNAVAILABLE),
        (AuthError::Internal, StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let response = error.into_response();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    }
}

#[test]
fn by_default_nobody_signs_in_and_every_visit_is_anonymous() {
    let service = AuthService::new(AuthConfig::default());
    assert_eq!(service.config().mode, AuthMode::Disabled);
    assert_eq!(
        service.login(&named("root"), None).expect_err("no sign-in"),
        AuthError::Unauthorized
    );
    let authorized = service
        .authorize(&named("root"), None)
        .expect("no token needed");
    assert_eq!(authorized.verified_username(), None);
    assert!(authorized.lease.expires_at.is_none());
}

#[tokio::test]
async fn shutdown_ends_anonymous_visits_too() {
    let service = AuthService::new(AuthConfig::default());
    let authorized = service.authorize(&HeaderMap::new(), None).expect("open");
    service.shutdown().expect("shutdown");
    tokio::time::timeout(Duration::from_secs(1), authorized.expired())
        .await
        .expect("shutdown expires");
    assert!(service.authorize(&HeaderMap::new(), None).is_err());
}

#[test]
fn a_missing_or_ambiguous_proxy_identity_is_refused() {
    let service = service();
    let mut headers = HeaderMap::new();
    assert_eq!(
        service.login(&headers, None).expect_err("no identity"),
        AuthError::Unauthorized
    );
    headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("alice"));
    headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
    assert_eq!(
        service.login(&headers, None).expect_err("two identities"),
        AuthError::Unauthorized
    );
}

#[test]
fn one_user_cannot_fill_the_registry_or_end_anyone_elses_visit() {
    let service = service();
    let bob = service.login(&named("bob"), None).expect("bob signs in");
    let first = login(&service);
    for _ in 0..MAX_SESSIONS_PER_USER {
        login(&service);
    }
    assert!(service.authorize(&bearer(&first.token), None).is_err());
    assert!(service.authorize(&bearer(&bob.token), None).is_ok());
    assert_eq!(
        service.inner.sessions.lock().expect("sessions").len(),
        MAX_SESSIONS_PER_USER + 1
    );
}

#[test]
fn refused_sign_ins_tell_the_operator_why() {
    let trusted: IpAddr = Ipv4Addr::new(192, 0, 2, 1).into();
    let service = AuthService::new(AuthConfig {
        mode: AuthMode::Proxy,
        trusted_proxies: vec![trusted],
        ..AuthConfig::default()
    });
    let stranger: IpAddr = Ipv4Addr::new(192, 0, 2, 9).into();
    let local: IpAddr = Ipv4Addr::LOCALHOST.into();
    let mut twice = named("alice");
    twice.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
    for (headers, from, refusal) in [
        (
            named("alice"),
            Some(stranger),
            LoginRefusal::UntrustedPeer(stranger),
        ),
        (
            named("alice"),
            Some(local),
            LoginRefusal::LoopbackPeer(local),
        ),
        (named("alice"), None, LoginRefusal::UnknownPeer),
        (
            HeaderMap::new(),
            Some(trusted),
            LoginRefusal::MissingIdentity,
        ),
        (twice, Some(trusted), LoginRefusal::RepeatedIdentity),
        (named(""), Some(trusted), LoginRefusal::InvalidIdentity),
    ] {
        let peer = from.map(|ip| SocketAddr::new(ip, 4000));
        assert_eq!(
            service.proxy_identity(&headers, peer).expect_err("refused"),
            refusal
        );
        assert_eq!(
            service.login(&headers, peer).expect_err("refused"),
            AuthError::Unauthorized
        );
    }
}
