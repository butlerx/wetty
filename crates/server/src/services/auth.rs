//! Browser-visit authentication and shared, revocable transport leases.
//!
//! Tokens live only in memory and travel in headers, never cookies or URLs.
//! The browser must discard its token on a fresh visit. A token intentionally
//! authorizes every pane and reconnect in that visit, without extending its TTL.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::response::{IntoResponse, Response};
use http::header::{AUTHORIZATION, CACHE_CONTROL, SEC_WEBSOCKET_PROTOCOL};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::config::auth::{AuthConfig, AuthMode, ProxyPeers};
use crate::state::AppState;

const MAX_SESSIONS: usize = 4096;
/// One user can't fill the registry: past this, their oldest visit ends.
const MAX_SESSIONS_PER_USER: usize = 64;
const MAX_USERNAME_BYTES: usize = 256;
/// Only this header carries proxy identity, and only at login from a trusted
/// peer or over a Unix socket. `X-Forwarded-For` is never consulted.
pub const PROXY_IDENTITY_HEADER: &str = "remote-user";
const WS_TOKEN_PREFIX: &str = "wetty-auth.";

/// An identity a trusted proxy vouched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub username: String,
}

/// The identity and a cloneable lease shared by all transports in one visit.
#[derive(Clone)]
pub struct Authorized {
    identity: Identity,
    verified: bool,
    lease: Lease,
}

impl fmt::Debug for Authorized {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Authorized")
            .field("identity", &self.identity)
            .field("verified", &self.verified)
            .field("lease", &"[REDACTED]")
            .finish()
    }
}

#[derive(Clone)]
struct Lease {
    revoked: watch::Receiver<bool>,
    expires_at: Option<Instant>,
}

impl Authorized {
    #[must_use]
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The username, unless authentication is disabled and nobody vouched for it.
    #[must_use]
    pub fn verified_username(&self) -> Option<&str> {
        self.verified.then_some(self.identity.username.as_str())
    }

    /// Resolves on logout, absolute expiry, service shutdown or destruction.
    /// Clones independently wait on the same revocation signal. This is a
    /// cancellation-safe future to select alongside transport IO and shutdown.
    pub async fn expired(&self) {
        let mut revoked = self.lease.revoked.clone();
        loop {
            if *revoked.borrow_and_update() {
                return;
            }
            if let Some(deadline) = self.lease.expires_at {
                tokio::select! {
                    () = tokio::time::sleep_until(deadline) => return,
                    result = revoked.changed() => {
                        if result.is_err() {
                            return;
                        }
                    }
                }
            } else if revoked.changed().await.is_err() {
                return;
            }
        }
    }
}

/// The only response containing an issued token. Never log this response body.
#[derive(Clone, Serialize)]
pub struct LoginResult {
    pub token: String,
    pub username: String,
    pub expires_in: u64,
}

impl fmt::Debug for LoginResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginResult")
            .field("token", &"[REDACTED]")
            .field("username", &self.username)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// No diagnostics or secrets reach a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("Authentication failed")]
    Unauthorized,
    #[error("Too many people are signed in. Try again later.")]
    Full,
    #[error("Sign-in is unavailable. Ask the administrator to check the server logs.")]
    Internal,
}

impl AuthError {
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Full => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let code = match self {
            Self::Unauthorized => "authentication-failed",
            Self::Full => "authentication-full",
            Self::Internal => "authentication-unavailable",
        };
        let mut response = crate::routes::problem::problem(self.status(), code, self.to_string());
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if self == Self::Unauthorized {
            response.headers_mut().insert(
                http::header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Bearer"),
            );
        }
        response
    }
}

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

struct Session {
    identity: Identity,
    expires_at: Instant,
    revoked: watch::Sender<bool>,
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
        if self.config().mode == AuthMode::Disabled {
            return Err(AuthError::Unauthorized);
        }
        self.issue(self.proxy_identity(headers, peer)?)
    }

    /// Checks only issued tokens in proxy mode. Proxy headers alone cannot
    /// authorize a terminal, even from a trusted peer. TTL is never renewed.
    ///
    /// # Errors
    /// Missing, malformed, revoked, unknown or expired credentials.
    pub fn authorize(
        &self,
        headers: &HeaderMap,
        _peer: Option<SocketAddr>,
    ) -> Result<Authorized, AuthError> {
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
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .map_err(|_| AuthError::Internal)?;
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
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .map_err(|_| AuthError::Internal)?;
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
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .map_err(|_| AuthError::Internal)?;
        for (_, session) in sessions.drain() {
            session.revoked.send_replace(true);
        }
        Ok(())
    }

    fn check_running(&self) -> Result<(), AuthError> {
        if *self.inner.shutdown.borrow() {
            Err(AuthError::Internal)
        } else {
            Ok(())
        }
    }

    fn proxy_identity(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<Identity, AuthError> {
        let trusted = match peer.map(|peer| peer.ip()) {
            None => self.config().proxy_peers == ProxyPeers::UnixSocket,
            // Any local user can connect from loopback, so it identifies no proxy.
            Some(ip) => {
                !ip.to_canonical().is_loopback() && self.config().trusted_proxies.contains(&ip)
            }
        };
        if !trusted {
            return Err(AuthError::Unauthorized);
        }
        let mut identities = headers.get_all(PROXY_IDENTITY_HEADER).iter();
        let username = identities
            .next()
            .ok_or(AuthError::Unauthorized)?
            .to_str()
            .map_err(|_| AuthError::Unauthorized)?;
        if identities.next().is_some() || !valid_username(username) {
            return Err(AuthError::Unauthorized);
        }
        Ok(Identity {
            username: username.to_owned(),
        })
    }

    fn issue(&self, identity: Identity) -> Result<LoginResult, AuthError> {
        let now = Instant::now();
        let expires_at = now
            .checked_add(self.config().session_timeout)
            .ok_or(AuthError::Internal)?;
        let mut sessions = self
            .inner
            .sessions
            .lock()
            .map_err(|_| AuthError::Internal)?;
        // Serializes issuance with shutdown's registry drain.
        self.check_running()?;
        cleanup(&mut sessions, now);
        if sessions.len() >= MAX_SESSIONS {
            return Err(AuthError::Full);
        }
        end_oldest_visit(&mut sessions, &identity);
        for _ in 0..3 {
            let mut random = [0_u8; 32];
            getrandom::fill(&mut random).map_err(|_| AuthError::Internal)?;
            let mut token = String::with_capacity(64);
            for byte in random {
                use std::fmt::Write;
                write!(&mut token, "{byte:02x}").map_err(|_| AuthError::Internal)?;
            }
            if sessions.contains_key(&token) {
                continue;
            }
            sessions.insert(
                token.clone(),
                Session {
                    identity: identity.clone(),
                    expires_at,
                    revoked: watch::channel(false).0,
                },
            );
            return Ok(LoginResult {
                token,
                username: identity.username,
                expires_in: self.config().session_timeout.as_secs(),
            });
        }
        Err(AuthError::Internal)
    }
}

fn cleanup(sessions: &mut HashMap<String, Session>, now: Instant) {
    sessions.retain(|_, session| {
        if session.expires_at <= now {
            session.revoked.send_replace(true);
            false
        } else {
            true
        }
    });
}

/// Makes room for one more visit by `identity`.
fn end_oldest_visit(sessions: &mut HashMap<String, Session>, identity: &Identity) {
    let own = || {
        sessions
            .iter()
            .filter(|(_, session)| session.identity == *identity)
    };
    if own().count() < MAX_SESSIONS_PER_USER {
        return;
    }
    let oldest = own()
        .min_by_key(|(_, session)| session.expires_at)
        .map(|(token, _)| token.clone());
    if let Some(session) = oldest.and_then(|token| sessions.remove(&token)) {
        session.revoked.send_replace(true);
    }
}

fn valid_username(username: &str) -> bool {
    !username.is_empty()
        && username.len() <= MAX_USERNAME_BYTES
        && username.trim() == username
        && !username.chars().any(char::is_control)
}

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Rejects duplicate/conflicting credentials rather than selecting whichever
/// header happens to be first. Other WebSocket subprotocols may coexist with
/// one `wetty-auth` offer, but do not themselves carry identity.
fn request_token(headers: &HeaderMap) -> Result<String, AuthError> {
    let mut token: Option<&str> = None;
    let mut authorizations = headers.get_all(AUTHORIZATION).iter();
    if let Some(value) = authorizations.next() {
        if authorizations.next().is_some() {
            return Err(AuthError::Unauthorized);
        }
        let value = value.to_str().map_err(|_| AuthError::Unauthorized)?;
        let (scheme, credential) = value.split_once(' ').ok_or(AuthError::Unauthorized)?;
        if !scheme.eq_ignore_ascii_case("Bearer") || !valid_token(credential) {
            return Err(AuthError::Unauthorized);
        }
        token = Some(credential);
    }
    let mut protocol_bytes = 0_usize;
    for value in headers.get_all(SEC_WEBSOCKET_PROTOCOL) {
        protocol_bytes = protocol_bytes.saturating_add(value.as_bytes().len());
        if protocol_bytes > 4096 {
            return Err(AuthError::Unauthorized);
        }
        let value = value.to_str().map_err(|_| AuthError::Unauthorized)?;
        for protocol in value.split(',').map(str::trim) {
            if let Some(credential) = protocol.strip_prefix(WS_TOKEN_PREFIX) {
                if token.is_some() || !valid_token(credential) {
                    return Err(AuthError::Unauthorized);
                }
                token = Some(credential);
            }
        }
    }
    token.map(str::to_owned).ok_or(AuthError::Unauthorized)
}

impl FromRequestParts<Arc<AppState>> for Authorized {
    type Rejection = AuthError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> impl std::future::Future<Output = Result<Self, Self::Rejection>> + Send {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0);
        std::future::ready(state.auth().authorize(&parts.headers, peer))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A visit signed in as `username`, through a proxy on a Unix socket.
    pub(crate) fn signed_in(username: &str) -> Authorized {
        let service = AuthService::new(AuthConfig {
            mode: AuthMode::Proxy,
            proxy_peers: ProxyPeers::UnixSocket,
            ..AuthConfig::default()
        });
        let identity = [(
            http::HeaderName::from_static(PROXY_IDENTITY_HEADER),
            username.parse().expect("header value"),
        )];
        let login = service
            .login(&HeaderMap::from_iter(identity), None)
            .expect("signed in");
        let bearer = format!("Bearer {}", login.token)
            .parse()
            .expect("header value");
        service
            .authorize(&HeaderMap::from_iter([(AUTHORIZATION, bearer)]), None)
            .expect("authorized")
    }
}

#[cfg(test)]
mod tests;
