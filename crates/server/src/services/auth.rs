//! Browser-visit authentication and shared, revocable transport leases.
//!
//! Tokens live only in memory and travel in headers, never cookies or URLs.
//! The browser must discard its token on a fresh visit. A token intentionally
//! authorizes every pane and reconnect in that visit, without extending its TTL.

mod credentials;
mod error;
mod proxy;
mod registry;
#[cfg(test)]
pub(crate) mod testing;
mod visit;

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};

use http::HeaderMap;
use tokio::sync::watch;
use tokio::time::Instant;

use self::credentials::{new_token, request_token};
use self::proxy::proxy_identity;
use self::registry::{MAX_SESSIONS, Session, cleanup, end_oldest_visit};
use self::visit::Lease;
use crate::config::auth::{AuthConfig, AuthMode};

pub use self::error::AuthError;
pub use self::proxy::PROXY_IDENTITY_HEADER;
pub use self::visit::{Authorized, Identity, LoginResult};

/// Clones share the same bounded token registry.
#[derive(Clone)]
pub struct AuthService {
    inner: Arc<Inner>,
}

struct Inner {
    config: AuthConfig,
    sessions: Mutex<HashMap<String, Session>>,
    shutdown: watch::Sender<bool>,
}

impl fmt::Debug for AuthService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // In particular, never format the registry's token keys.
        f.debug_struct("AuthService")
            .field("config", &self.inner.config)
            .finish_non_exhaustive()
    }
}

impl AuthService {
    #[must_use]
    pub fn new(config: AuthConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                sessions: Mutex::new(HashMap::new()),
                shutdown: watch::channel(false).0,
            }),
        }
    }

    #[must_use]
    pub fn config(&self) -> &AuthConfig {
        &self.inner.config
    }

    /// Starts a visit for the user a trusted proxy names, until an absolute deadline.
    ///
    /// # Errors
    /// No trusted identity, sign-in disabled, a full registry, or shutdown.
    pub fn login(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<LoginResult, AuthError> {
        self.check_running()?;
        let identity = proxy_identity(self.config(), headers, peer).map_err(|refusal| {
            tracing::warn!(reason = %refusal, "refused a sign-in");
            AuthError::Unauthorized
        })?;
        self.issue(identity)
    }

    /// Checks only issued tokens in proxy mode. Proxy headers alone cannot
    /// authorize a terminal, even from a trusted peer. TTL is never renewed.
    ///
    /// # Errors
    /// Missing, malformed, revoked, unknown or expired credentials.
    pub fn authorize(&self, headers: &HeaderMap) -> Result<Authorized, AuthError> {
        self.check_running()?;
        if self.config().mode == AuthMode::Disabled {
            return Ok(Authorized {
                identity: Identity {
                    username: "anonymous".to_owned(),
                },
                verified: false,
                lease: Lease {
                    revoked: self.inner.shutdown.subscribe(),
                    expires_at: None,
                },
            });
        }
        let token = request_token(headers)?;
        let mut sessions = self.sessions()?;
        cleanup(&mut sessions, Instant::now());
        let session = sessions.get(&token).ok_or(AuthError::Unauthorized)?;
        Ok(Authorized {
            identity: session.identity.clone(),
            verified: true,
            lease: Lease {
                revoked: session.revoked.subscribe(),
                expires_at: Some(session.expires_at),
            },
        })
    }

    /// Revokes the visit, immediately waking every already-open transport.
    ///
    /// # Errors
    /// Missing, malformed, revoked or expired credentials.
    pub fn revoke(&self, headers: &HeaderMap) -> Result<(), AuthError> {
        self.check_running()?;
        if self.config().mode == AuthMode::Disabled {
            // Disabled mode has no per-visit authentication to revoke.
            return Ok(());
        }
        let token = request_token(headers)?;
        let mut sessions = self.sessions()?;
        cleanup(&mut sessions, Instant::now());
        let session = sessions.remove(&token).ok_or(AuthError::Unauthorized)?;
        session.revoked.send_replace(true);
        Ok(())
    }

    /// Optional shutdown hook: rejects further requests and expires all leases,
    /// including anonymous ones. Dropping the last service also ends leases.
    ///
    /// # Errors
    /// An unavailable token registry.
    pub fn shutdown(&self) -> Result<(), AuthError> {
        self.inner.shutdown.send_replace(true);
        let mut sessions = self.sessions()?;
        for (_, session) in sessions.drain() {
            session.revoked.send_replace(true);
        }
        Ok(())
    }

    fn sessions(&self) -> Result<MutexGuard<'_, HashMap<String, Session>>, AuthError> {
        self.inner.sessions.lock().map_err(|_| {
            tracing::error!("the visit registry is unusable after a panic: restart WeTTY");
            AuthError::Internal
        })
    }

    fn check_running(&self) -> Result<(), AuthError> {
        if *self.inner.shutdown.borrow() {
            Err(AuthError::Internal)
        } else {
            Ok(())
        }
    }

    fn issue(&self, identity: Identity) -> Result<LoginResult, AuthError> {
        let now = Instant::now();
        let expires_at = now
            .checked_add(self.config().session_timeout)
            .ok_or(AuthError::Internal)?;
        let mut sessions = self.sessions()?;
        // Serializes issuance with shutdown's registry drain.
        self.check_running()?;
        cleanup(&mut sessions, now);
        let token = new_token()?;
        // First, so that a user at their own limit can sign in to a full registry.
        end_oldest_visit(&mut sessions, &identity);
        if sessions.len() >= MAX_SESSIONS {
            return Err(AuthError::Full);
        }
        sessions.insert(
            token.clone(),
            Session {
                identity: identity.clone(),
                expires_at,
                revoked: watch::channel(false).0,
            },
        );
        Ok(LoginResult {
            token,
            username: identity.username,
            expires_in: self.config().session_timeout.as_secs(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use http::header::SEC_WEBSOCKET_PROTOCOL;

    use super::credentials::valid_token;
    use super::testing::{bearer, login, named, service, with_config};
    use super::*;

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
            let authorized = service.clone().authorize(&headers).expect("issued token");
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
                .authorize(&websocket)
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
            .authorize(&bearer(&result.token))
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
        let a = service.authorize(&headers).expect("authorized");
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
            service.authorize(&headers).expect_err("revoked"),
            AuthError::Unauthorized
        );
        assert_eq!(service.revoke(&headers), Err(AuthError::Unauthorized));
        assert!(service.authorize(&bearer(&second.token)).is_ok());
    }

    #[tokio::test]
    async fn absolute_ttl_is_not_extended_by_authorization_or_cloning() {
        let service = with_config(AuthConfig {
            session_timeout: Duration::from_millis(500),
            ..AuthConfig::default()
        });
        let result = login(&service);
        let headers = bearer(&result.token);
        let a = service.authorize(&headers).expect("authorized");
        let b = service.authorize(&headers).expect("still within lease");
        assert_eq!(a.lease.expires_at, b.lease.expires_at);
        tokio::time::timeout(Duration::from_secs(2), a.expired())
            .await
            .expect("open lease expires");
        tokio::time::timeout(Duration::from_millis(1), b.expired())
            .await
            .expect("reconnected lease expires");
        assert_eq!(
            service.authorize(&headers).expect_err("expired"),
            AuthError::Unauthorized
        );
        assert!(service.inner.sessions.lock().expect("sessions").is_empty());
    }

    #[tokio::test]
    async fn dropping_the_service_expires_outstanding_leases() {
        let service = service();
        let result = login(&service);
        let authorized = service
            .authorize(&bearer(&result.token))
            .expect("authorized");
        drop(service);
        tokio::time::timeout(Duration::from_secs(1), authorized.expired())
            .await
            .expect("service ended");
    }

    #[test]
    fn malformed_or_unknown_tokens_fail_without_logging_or_accepting_user_headers() {
        let service = service();
        assert_eq!(
            service
                .authorize(&HeaderMap::new())
                .expect_err("missing token"),
            AuthError::Unauthorized
        );
        assert_eq!(
            service
                .authorize(&bearer(&"a".repeat(64)))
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
                        identity: Identity {
                            username: format!("user{index}"),
                        },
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
    fn by_default_nobody_signs_in_and_every_visit_is_anonymous() {
        let service = AuthService::new(AuthConfig::default());
        assert_eq!(service.config().mode, AuthMode::Disabled);
        assert_eq!(
            service.login(&named("root"), None).expect_err("no sign-in"),
            AuthError::Unauthorized
        );
        let authorized = service.authorize(&named("root")).expect("no token needed");
        assert_eq!(authorized.verified_username(), None);
        assert!(authorized.lease.expires_at.is_none());
    }

    #[tokio::test]
    async fn shutdown_ends_anonymous_visits_too() {
        let service = AuthService::new(AuthConfig::default());
        let authorized = service.authorize(&HeaderMap::new()).expect("open");
        service.shutdown().expect("shutdown");
        tokio::time::timeout(Duration::from_secs(1), authorized.expired())
            .await
            .expect("shutdown expires");
        assert!(service.authorize(&HeaderMap::new()).is_err());
    }
}
