//! No test submits a real OS password or calls the production PAM verifier.

use super::*;
use http::header::COOKIE;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};

fn service() -> AuthService {
    with_config(AuthConfig {
        allow_insecure: true,
        ..AuthConfig::default()
    })
}

fn with_config(config: AuthConfig) -> AuthService {
    AuthService::with_verifier(
        config,
        Arc::new(|_, username, password| {
            if username == "alice" && password == "test-password" {
                // Simulates a PAM module mapping an input user to a canonical user.
                Ok(Identity {
                    username: "canonical-alice".to_owned(),
                })
            } else {
                Err(AuthError::Unauthorized)
            }
        }),
    )
}

async fn login(service: &AuthService) -> LoginResult {
    service
        .login(
            Some("alice".to_owned()),
            Some("test-password".to_owned()),
            &HeaderMap::new(),
            None,
        )
        .await
        .expect("injected login succeeds")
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

#[test]
fn defaults_require_pam_without_implicit_proxy_or_insecure_trust() {
    let config = AuthConfig::default();
    assert_eq!(config.mode, AuthMode::Pam);
    assert_eq!(config.pam_service, "wetty");
    assert_eq!(config.session_timeout, Duration::from_secs(3600));
    assert!(config.trusted_proxies.is_empty());
    assert!(!config.allow_insecure);
    assert!(!config.secure_transport);
    assert_eq!(
        serde_json::to_string(&AuthMode::Pam).expect("mode serializes"),
        "\"pam\""
    );
}

#[tokio::test]
async fn fresh_tokens_share_a_canonical_identity_across_panes_and_reconnects() {
    let service = service();
    let first = login(&service).await;
    let second = login(&service).await;
    assert!(valid_token(&first.token));
    assert!(valid_token(&second.token));
    assert_ne!(first.token, second.token);
    assert_eq!(first.username, "canonical-alice");
    assert_eq!(first.expires_in, 3600);
    let headers = bearer(&first.token);
    for _ in 0..4 {
        let authorized = service
            .clone()
            .authorize(&headers, None)
            .expect("issued token");
        assert_eq!(authorized.identity().username, "canonical-alice");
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
    let result = login(&service).await;
    let authorized = service
        .authorize(&bearer(&result.token), None)
        .expect("authorized");
    for debug in [
        format!("{result:?}"),
        format!("{authorized:?}"),
        format!("{service:?}"),
    ] {
        assert!(!debug.contains(&result.token));
        assert!(!debug.contains("test-password"));
    }
    assert!(format!("{result:?}").contains("[REDACTED]"));
    assert!(format!("{authorized:?}").contains("[REDACTED]"));
    let serialized = serde_json::to_value(&result).expect("login serializes");
    assert_eq!(serialized["token"], result.token);
    assert_eq!(serialized["username"], result.username);
    assert_eq!(serialized["expires_in"], 3600);
}

#[tokio::test]
async fn invalid_credentials_have_one_generic_error_and_no_fallback() {
    let service = service();
    let mut forged = HeaderMap::new();
    forged.insert(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
    for (username, password) in [
        (None, None),
        (Some("alice"), None),
        (Some("alice"), Some("")),
        (Some("unknown"), Some("test-password")),
        (Some("alice"), Some("wrong")),
        (Some("\0alice"), Some("test-password")),
        (Some("alice"), Some("bad\0password")),
    ] {
        let error = service
            .login(
                username.map(str::to_owned),
                password.map(str::to_owned),
                &forged,
                None,
            )
            .await
            .expect_err("invalid credentials");
        assert_eq!(error, AuthError::Unauthorized);
        assert_eq!(error.to_string(), "Authentication failed");
    }
    assert!(service.inner.sessions.lock().expect("sessions").is_empty());
}

#[tokio::test]
async fn pam_ignores_forged_proxy_identity_even_on_success() {
    let service = service();
    let mut headers = HeaderMap::new();
    headers.insert(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
    let result = service
        .login(
            Some("alice".to_owned()),
            Some("test-password".to_owned()),
            &headers,
            None,
        )
        .await
        .expect("PAM-mode injected verifier");
    assert_eq!(result.username, "canonical-alice");
    assert_eq!(
        service.authorize(&headers, None).expect_err("no token"),
        AuthError::Unauthorized
    );
}

#[tokio::test]
async fn logout_wakes_every_clone_and_does_not_revoke_other_visits() {
    let service = service();
    let first = login(&service).await;
    let second = login(&service).await;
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
        allow_insecure: true,
        session_timeout: Duration::from_millis(500),
        ..AuthConfig::default()
    });
    let result = login(&service).await;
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
async fn disabled_is_explicit_anonymous_but_login_still_mints_fresh_tokens() {
    let service = with_config(AuthConfig {
        mode: AuthMode::Disabled,
        ..AuthConfig::default()
    });
    let a = service
        .login(None, None, &HeaderMap::new(), None)
        .await
        .expect("disabled login");
    let b = service
        .login(None, None, &HeaderMap::new(), None)
        .await
        .expect("disabled login");
    assert!(valid_token(&a.token));
    assert_ne!(a.token, b.token);
    assert_eq!(a.username, "anonymous");
    let authorized = service
        .authorize(&HeaderMap::new(), None)
        .expect("explicit bypass");
    assert_eq!(authorized.identity().username, "anonymous");
    assert!(authorized.lease.expires_at.is_none());
    assert!(service.revoke(&HeaderMap::new()).is_ok());
    service.shutdown().expect("shutdown");
    tokio::time::timeout(Duration::from_secs(1), authorized.expired())
        .await
        .expect("shutdown expires");
    assert!(service.authorize(&HeaderMap::new(), None).is_err());
    assert!(
        service
            .login(None, None, &HeaderMap::new(), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn dropping_the_service_expires_outstanding_leases() {
    let service = service();
    let result = login(&service).await;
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
    let service = with_config(AuthConfig {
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
            service
                .login(None, None, &headers, socket)
                .await
                .expect_err("forged proxy"),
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
        .login(
            Some("root".to_owned()),
            Some("ignored".to_owned()),
            &headers,
            Some(peer(trusted, 42)),
        )
        .await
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
    let tcp = with_config(AuthConfig {
        mode: AuthMode::Proxy,
        trusted_proxies: loopback.to_vec(),
        ..AuthConfig::default()
    });
    for ip in loopback {
        assert_eq!(
            tcp.login(None, None, &headers, Some(SocketAddr::new(ip, 42)))
                .await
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
        .login(None, None, &headers, None)
        .await
        .expect("only the proxy can open the socket");
    assert_eq!(login.username, "root");
}

#[tokio::test]
async fn proxy_never_falls_back_to_body_credentials_or_duplicate_identity_headers() {
    let trusted = Ipv4Addr::new(10, 1, 2, 3);
    let service = with_config(AuthConfig {
        mode: AuthMode::Proxy,
        trusted_proxies: vec![trusted.into()],
        ..AuthConfig::default()
    });
    let mut headers = HeaderMap::new();
    assert_eq!(
        service
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &headers,
                Some(peer(trusted, 1))
            )
            .await
            .expect_err("missing proxy header"),
        AuthError::Unauthorized
    );
    headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("alice"));
    headers.append(PROXY_IDENTITY_HEADER, HeaderValue::from_static("root"));
    assert_eq!(
        service
            .login(None, None, &headers, Some(peer(trusted, 1)))
            .await
            .expect_err("ambiguous proxy identity"),
        AuthError::Unauthorized
    );
    let no_trust = with_config(AuthConfig {
        mode: AuthMode::Proxy,
        ..AuthConfig::default()
    });
    assert!(
        no_trust
            .login(None, None, &headers, Some(peer(trusted, 1)))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn pam_requires_tls_or_explicit_exception_not_proxy_peer_or_forwarded_proto() {
    let service = with_config(AuthConfig::default());
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    for socket in [
        None,
        Some(peer(Ipv4Addr::LOCALHOST, 42)),
        Some(SocketAddr::from((Ipv6Addr::LOCALHOST, 42))),
        Some(peer(Ipv4Addr::new(192, 0, 2, 1), 42)),
    ] {
        assert_eq!(
            service
                .login(
                    Some("alice".to_owned()),
                    Some("test-password".to_owned()),
                    &headers,
                    socket
                )
                .await
                .expect_err("insecure request"),
            AuthError::InsecureTransport
        );
    }
    assert!(
        service.inner.sessions.lock().expect("sessions").is_empty(),
        "untrusted transport must not issue a visit token"
    );
    let allowed = with_config(AuthConfig {
        allow_insecure: true,
        ..AuthConfig::default()
    });
    assert!(
        allowed
            .login(
                Some("alice".into()),
                Some("test-password".into()),
                &headers,
                Some(peer(Ipv4Addr::LOCALHOST, 42))
            )
            .await
            .is_ok()
    );
    let secure = with_config(AuthConfig {
        secure_transport: true,
        ..AuthConfig::default()
    });
    assert!(
        secure
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &headers,
                None
            )
            .await
            .is_ok()
    );
    headers.insert(
        http::header::ORIGIN,
        HeaderValue::from_static("http://wetty.example"),
    );
    assert_eq!(
        secure
            .login(
                Some("alice".into()),
                Some("test-password".into()),
                &headers,
                Some(peer(Ipv4Addr::LOCALHOST, 42))
            )
            .await
            .expect_err("plaintext browser origin"),
        AuthError::InsecureTransport
    );
    assert_eq!(login(&self::service()).await.token.len(), 64);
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

#[tokio::test]
async fn per_peer_limits_include_missing_peer_and_cannot_reset_by_changing_port() {
    let service = service();
    for _ in 0..ATTEMPTS_PER_PEER {
        assert_eq!(
            service
                .login(None, None, &HeaderMap::new(), None)
                .await
                .expect_err("missing credentials"),
            AuthError::Unauthorized
        );
    }
    assert_eq!(
        service
            .login(None, None, &HeaderMap::new(), None)
            .await
            .expect_err("sentinel limited"),
        AuthError::RateLimited
    );
    for port in 0..u16::try_from(ATTEMPTS_PER_PEER).expect("small limit") {
        assert_eq!(
            service
                .login(
                    None,
                    None,
                    &HeaderMap::new(),
                    Some(peer(Ipv4Addr::LOCALHOST, port))
                )
                .await
                .expect_err("missing credentials"),
            AuthError::Unauthorized
        );
    }
    assert_eq!(
        service
            .login(
                None,
                None,
                &HeaderMap::new(),
                Some(peer(Ipv4Addr::LOCALHOST, 5000))
            )
            .await
            .expect_err("same IP limited"),
        AuthError::RateLimited
    );
}

#[test]
fn peer_rejections_do_not_consume_everyones_global_login_budget() {
    let service = service();
    let attacker = Some(peer(Ipv4Addr::new(192, 0, 2, 1), 1));
    for _ in 0..ATTEMPTS_PER_PEER {
        service.admit_login(attacker).expect("admitted peer");
    }
    for _ in 0..ATTEMPTS_GLOBAL * 2 {
        assert_eq!(service.admit_login(attacker), Err(AuthError::RateLimited));
    }
    assert_eq!(
        service
            .inner
            .attempts
            .lock()
            .expect("attempts")
            .global
            .count,
        ATTEMPTS_PER_PEER
    );
    assert!(
        service
            .admit_login(Some(peer(Ipv4Addr::new(192, 0, 2, 2), 1)))
            .is_ok()
    );
}

#[test]
fn global_rate_and_peer_map_are_bounded_without_active_bucket_eviction() {
    let service = service();
    for index in 1..=ATTEMPTS_GLOBAL {
        let ip = Ipv6Addr::from(u128::try_from(index).expect("small index"));
        service
            .admit_login(Some(SocketAddr::from((ip, 1))))
            .expect("global admission");
    }
    assert_eq!(service.admit_login(None), Err(AuthError::RateLimited));
    assert_eq!(
        service.inner.attempts.lock().expect("attempts").peers.len(),
        ATTEMPTS_GLOBAL
    );
    let service = self::service();
    {
        let mut attempts = service.inner.attempts.lock().expect("attempts");
        for index in 0..MAX_PEERS {
            attempts.peers.insert(
                Some(Ipv6Addr::from(u128::try_from(index).expect("small index")).into()),
                Bucket::new(Instant::now()),
            );
        }
    }
    assert_eq!(service.admit_login(None), Err(AuthError::RateLimited));
    assert_eq!(
        service.inner.attempts.lock().expect("attempts").peers.len(),
        MAX_PEERS
    );
}

#[tokio::test]
async fn stale_rate_buckets_are_cleaned_and_limits_reset() {
    let service = service();
    for _ in 0..ATTEMPTS_PER_PEER {
        service.admit_login(None).expect("initial window");
    }
    assert_eq!(service.admit_login(None), Err(AuthError::RateLimited));
    {
        let mut attempts = service.inner.attempts.lock().expect("attempts");
        attempts.global.start = Instant::now() - RATE_WINDOW;
        for bucket in attempts.peers.values_mut() {
            bucket.start = Instant::now() - RATE_WINDOW;
        }
    }
    service
        .admit_login(Some(peer(Ipv4Addr::LOCALHOST, 1)))
        .expect("new window");
    assert_eq!(
        service.inner.attempts.lock().expect("attempts").peers.len(),
        1
    );
    service.admit_login(None).expect("sentinel also reset");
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
        AuthError::RateLimited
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

#[tokio::test]
async fn pam_concurrency_is_bounded_before_dispatching_the_verifier() {
    let calls = Arc::new(AtomicUsize::new(0));
    let recorded = Arc::clone(&calls);
    let service = AuthService::with_verifier(
        AuthConfig {
            allow_insecure: true,
            ..AuthConfig::default()
        },
        Arc::new(move |_, _, _| {
            recorded.fetch_add(1, Ordering::SeqCst);
            Ok(Identity {
                username: "alice".to_owned(),
            })
        }),
    );
    let _all_slots = Arc::clone(&service.inner.pam_slots)
        .try_acquire_many_owned(u32::try_from(PAM_CONCURRENCY).expect("small bound"))
        .expect("hold all slots");
    assert_eq!(
        service
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &HeaderMap::new(),
                None
            )
            .await
            .expect_err("no PAM slots"),
        AuthError::RateLimited
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancelled_requests_cannot_release_a_still_running_pam_slot() {
    // The guard also releases the blocking verifier if an assertion panics.
    struct ReleaseOnDrop(std::sync::mpsc::Sender<()>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let (started, ready) = tokio::sync::oneshot::channel();
    let started = Mutex::new(Some(started));
    let (release, finish) = std::sync::mpsc::channel();
    let finish = Mutex::new(finish);
    let release = ReleaseOnDrop(release);
    let service = AuthService::with_verifier(
        AuthConfig {
            allow_insecure: true,
            ..AuthConfig::default()
        },
        Arc::new(move |_, _, _| {
            if let Some(started) = started.lock().expect("start signal").take() {
                let _ = started.send(());
            }
            finish
                .lock()
                .expect("finish signal")
                .recv()
                .expect("release verifier");
            Ok(Identity {
                username: "alice".to_owned(),
            })
        }),
    );
    let request_service = service.clone();
    let request = tokio::spawn(async move {
        request_service
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &HeaderMap::new(),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), ready)
        .await
        .expect("verifier starts")
        .expect("start notification");
    request.abort();
    assert!(request.await.expect_err("request cancelled").is_cancelled());
    assert_eq!(
        service.inner.pam_slots.available_permits(),
        PAM_CONCURRENCY - 1
    );
    let _other_slots = Arc::clone(&service.inner.pam_slots)
        .try_acquire_many_owned(u32::try_from(PAM_CONCURRENCY - 1).expect("small bound"))
        .expect("occupy remaining slots");
    assert_eq!(
        service
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &HeaderMap::new(),
                None
            )
            .await
            .expect_err("blocking task still bounded"),
        AuthError::RateLimited
    );
    release.0.send(()).expect("finish blocking task");
    let _completed_slot = tokio::time::timeout(
        Duration::from_secs(2),
        Arc::clone(&service.inner.pam_slots).acquire_owned(),
    )
    .await
    .expect("blocking task releases slot after completion")
    .expect("semaphore open");
}

#[tokio::test]
async fn unavailable_verifier_fails_closed_without_anonymous_or_proxy_fallback() {
    let service = AuthService::with_verifier(
        AuthConfig {
            allow_insecure: true,
            ..AuthConfig::default()
        },
        Arc::new(|_, _, _| Err(AuthError::Internal)),
    );
    assert_eq!(
        service
            .login(
                Some("alice".to_owned()),
                Some("test-password".to_owned()),
                &HeaderMap::new(),
                None
            )
            .await
            .expect_err("unavailable"),
        AuthError::Internal
    );
    assert!(service.authorize(&HeaderMap::new(), None).is_err());
}

#[test]
fn errors_have_generic_statuses_and_are_not_cacheable() {
    for (error, status) in [
        (AuthError::Unauthorized, StatusCode::UNAUTHORIZED),
        (AuthError::RateLimited, StatusCode::TOO_MANY_REQUESTS),
        (AuthError::Internal, StatusCode::INTERNAL_SERVER_ERROR),
        (AuthError::InsecureTransport, StatusCode::FORBIDDEN),
    ] {
        let response = error.into_response();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    }
}
