//! Browser-visit authentication and shared, revocable transport leases.
//!
//! Tokens live only in memory and travel in headers, never cookies or URLs.
//! The browser must discard its token on a fresh visit. A token intentionally
//! authorizes every pane and reconnect in that visit, without extending its TTL.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::response::{IntoResponse, Response};
use http::header::{AUTHORIZATION, CACHE_CONTROL, SEC_WEBSOCKET_PROTOCOL, WWW_AUTHENTICATE};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::config::auth::{AuthConfig, AuthMode, ProxyPeers};
use crate::routes::problem::problem;
use crate::state::AppState;

const MAX_SESSIONS: usize = 4096;
/// One user can't fill the registry: past this, their oldest visit ends.
const MAX_SESSIONS_PER_USER: usize = 64;
const MAX_USERNAME_BYTES: usize = 256;
/// The most `Sec-WebSocket-Protocol` text to read.
const MAX_PROTOCOL_BYTES: usize = 4096;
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

/// Why a sign-in was refused. For the log only: the browser learns nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum LoginRefusal {
    #[error("sign-in is turned off (server.auth.mode is disabled)")]
    Disabled,
    #[error("{0} is not a trusted proxy: if it is yours, add it to server.auth.trustedProxies")]
    UntrustedPeer(IpAddr),
    #[error(
        "{0} is a loopback address, which is never trusted: connect the proxy over a Unix socket (server.socket)"
    )]
    LoopbackPeer(IpAddr),
    #[error("the connection's address is unknown, so its proxy can't be trusted")]
    UnknownPeer,
    #[error("the proxy sent no Remote-User header")]
    MissingIdentity,
    #[error("the proxy sent more than one Remote-User header: it must replace the browser's own")]
    RepeatedIdentity,
    #[error(
        "the proxy's Remote-User header isn't a usable name: send 1 to {MAX_USERNAME_BYTES} bytes of printable ASCII without spaces around it"
    )]
    InvalidIdentity,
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
        let challenge = (self == Self::Unauthorized).then_some([(WWW_AUTHENTICATE, "Bearer")]);
        (
            [(CACHE_CONTROL, "no-store")],
            challenge,
            problem(self.status(), code, self.to_string()),
        )
            .into_response()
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
        let identity = self.proxy_identity(headers, peer).map_err(|refusal| {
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

    fn proxy_identity(
        &self,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<Identity, LoginRefusal> {
        if self.config().mode == AuthMode::Disabled {
            return Err(LoginRefusal::Disabled);
        }
        match peer.map(|peer| peer.ip()) {
            None if self.config().proxy_peers == ProxyPeers::UnixSocket => {}
            None => return Err(LoginRefusal::UnknownPeer),
            // Any local user can connect from loopback, so it identifies no proxy.
            Some(ip) if ip.to_canonical().is_loopback() => {
                return Err(LoginRefusal::LoopbackPeer(ip));
            }
            Some(ip) if self.config().trusted_proxies.contains(&ip) => {}
            Some(ip) => return Err(LoginRefusal::UntrustedPeer(ip)),
        }
        let mut identities = headers.get_all(PROXY_IDENTITY_HEADER).iter();
        let identity = identities.next().ok_or(LoginRefusal::MissingIdentity)?;
        if identities.next().is_some() {
            return Err(LoginRefusal::RepeatedIdentity);
        }
        identity
            .to_str()
            .ok()
            .filter(|username| valid_username(username))
            .map(|username| Identity {
                username: username.to_owned(),
            })
            .ok_or(LoginRefusal::InvalidIdentity)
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
        if sessions.len() >= MAX_SESSIONS {
            return Err(AuthError::Full);
        }
        end_oldest_visit(&mut sessions, &identity);
        let token = new_token()?;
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

/// 256 random bits, in hex: too many for two visits to ever share a token.
fn new_token() -> Result<String, AuthError> {
    let mut random = [[0_u8; 16]; 2];
    getrandom::fill(random.as_flattened_mut()).map_err(|error| {
        tracing::error!(%error, "couldn't get random bytes for a visit token");
        AuthError::Internal
    })?;
    let [high, low] = random.map(u128::from_be_bytes);
    Ok(format!("{high:032x}{low:032x}"))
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
    let mut offered = bearer_token(headers)?
        .into_iter()
        .chain(protocol_tokens(headers)?);
    match (offered.next(), offered.next()) {
        (Some(token), None) if valid_token(token) => Ok(token.to_owned()),
        _ => Err(AuthError::Unauthorized),
    }
}

/// The credential in an `Authorization` header, which may only be a Bearer one.
fn bearer_token(headers: &HeaderMap) -> Result<Option<&str>, AuthError> {
    let mut values = headers.get_all(AUTHORIZATION).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => value
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
            .map(|(_, token)| Some(token))
            .ok_or(AuthError::Unauthorized),
        _ => Err(AuthError::Unauthorized),
    }
}

/// The credentials among the offered WebSocket subprotocols.
fn protocol_tokens(headers: &HeaderMap) -> Result<Vec<&str>, AuthError> {
    let values = headers.get_all(SEC_WEBSOCKET_PROTOCOL);
    if values.iter().map(HeaderValue::len).sum::<usize>() > MAX_PROTOCOL_BYTES {
        return Err(AuthError::Unauthorized);
    }
    let lists = values
        .iter()
        .map(HeaderValue::to_str)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| AuthError::Unauthorized)?;
    Ok(lists
        .into_iter()
        .flat_map(|list| list.split(','))
        .filter_map(|protocol| protocol.trim().strip_prefix(WS_TOKEN_PREFIX))
        .collect())
}

impl FromRequestParts<Arc<AppState>> for Authorized {
    type Rejection = AuthError;

    fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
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
