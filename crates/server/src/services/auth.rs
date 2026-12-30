//! Browser-visit authentication and shared, revocable transport leases.
//!
//! Tokens live only in memory and travel in headers, never cookies or URLs.
//! The browser must discard its token on a fresh visit. A token intentionally
//! authorizes every pane and reconnect in that visit, without extending its TTL.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::response::{IntoResponse, Response};
use http::header::{AUTHORIZATION, CACHE_CONTROL, SEC_WEBSOCKET_PROTOCOL};
use http::request::Parts;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::Serialize;
use tokio::sync::{Semaphore, watch};
use tokio::time::Instant;

use crate::config::auth::{AuthConfig, AuthMode, ProxyPeers};
use crate::state::AppState;

const MAX_SESSIONS: usize = 4096;
const MAX_PEERS: usize = 2048;
const ATTEMPTS_PER_PEER: usize = 10;
const ATTEMPTS_GLOBAL: usize = 120;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const PAM_CONCURRENCY: usize = 8;
/// Shorter than the HTTP request timeout, so the browser gets this service's error.
pub(crate) const PAM_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_USERNAME_BYTES: usize = 256;
const MAX_PASSWORD_BYTES: usize = 4096;
/// Only this header carries proxy identity, and only at login from a trusted
/// peer or over a Unix socket. `X-Forwarded-For` is never consulted.
pub const PROXY_IDENTITY_HEADER: &str = "remote-user";
const WS_TOKEN_PREFIX: &str = "wetty-auth.";

type Verifier = dyn Fn(&str, String, String) -> Result<Identity, AuthError> + Send + Sync;

/// A canonical, verified OS/PAM or trusted-proxy identity.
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

/// No PAM diagnostics, account-existence hints or secrets reach a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("Authentication failed")]
    Unauthorized,
    #[error("Too many authentication attempts. Wait 60 seconds before trying again.")]
    RateLimited,
    #[error(
        "Authentication is unavailable. Ask the administrator to check the configured PAM policy, required modules, and server logs."
    )]
    Internal,
    #[error(
        "Password sign-in requires HTTPS. Use the secure WeTTY URL; for trusted TLS termination, the administrator must explicitly configure server.auth.allowInsecure."
    )]
    InsecureTransport,
}

impl AuthError {
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            Self::InsecureTransport => StatusCode::FORBIDDEN,
        }
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let code = match self {
            Self::Unauthorized => "authentication-failed",
            Self::RateLimited => "authentication-rate-limited",
            Self::Internal => "authentication-unavailable",
            Self::InsecureTransport => "authentication-insecure-transport",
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
        } else if self == Self::RateLimited {
            response
                .headers_mut()
                .insert(http::header::RETRY_AFTER, HeaderValue::from_static("60"));
        }
        response
    }
}

/// Clones share the same bounded token registry, rate limits and PAM bound.
#[derive(Clone)]
pub struct AuthService {
    inner: Arc<Inner>,
}

struct Inner {
    config: AuthConfig,
    sessions: Mutex<HashMap<String, Session>>,
    attempts: Mutex<Attempts>,
    pam_slots: Arc<Semaphore>,
    verifier: Arc<Verifier>,
    shutdown: watch::Sender<bool>,
}

struct Session {
    identity: Identity,
    expires_at: Instant,
    revoked: watch::Sender<bool>,
}

struct Attempts {
    peers: HashMap<Option<IpAddr>, Bucket>,
    global: Bucket,
}

struct Bucket {
    start: Instant,
    count: usize,
}

impl Bucket {
    fn new(now: Instant) -> Self {
        Self {
            start: now,
            count: 0,
        }
    }

    fn take(&mut self, now: Instant, limit: usize) -> Result<(), AuthError> {
        if now.duration_since(self.start) >= RATE_WINDOW {
            *self = Self::new(now);
        }
        if self.count >= limit {
            return Err(AuthError::RateLimited);
        }
        self.count += 1;
        Ok(())
    }
}

impl fmt::Debug for AuthService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // In particular, never format the registry's token keys or verifier.
        f.debug_struct("AuthService")
            .field("config", &self.inner.config)
            .finish_non_exhaustive()
    }
}

impl AuthService {
    #[must_use]
    pub fn new(config: AuthConfig) -> Self {
        Self::with_verifier(
            config,
            Arc::new(|service, username, password| verify_pam(service, &username, password)),
        )
    }

    // Test injection is private and cannot be selected by production config.
    fn with_verifier(config: AuthConfig, verifier: Arc<Verifier>) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                sessions: Mutex::new(HashMap::new()),
                attempts: Mutex::new(Attempts {
                    peers: HashMap::new(),
                    global: Bucket::new(Instant::now()),
                }),
                pam_slots: Arc::new(Semaphore::new(PAM_CONCURRENCY)),
                verifier,
                shutdown: watch::channel(false).0,
            }),
        }
    }

    #[must_use]
    pub fn config(&self) -> &AuthConfig {
        &self.inner.config
    }

    /// Verifies one fresh login and issues a bounded, absolute-duration lease.
    /// Rate admission happens before credential validation or blocking work.
    /// Missing peers share a sentinel bucket; no forwarding header changes it.
    ///
    /// # Errors
    /// Generic invalid credentials, rate exhaustion, or unavailable verifier.
    pub async fn login(
        &self,
        username: Option<String>,
        password: Option<String>,
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
    ) -> Result<LoginResult, AuthError> {
        self.check_running()?;
        self.admit_login(peer)?;
        let identity = match self.config().mode {
            AuthMode::Disabled => Identity {
                username: "anonymous".to_owned(),
            },
            AuthMode::Proxy => self.proxy_identity(headers, peer)?,
            AuthMode::Pam => {
                // A loopback/Unix proxy hop does not establish browser-facing TLS.
                // Only WeTTY TLS or an explicit operator exception permits passwords.
                // X-Forwarded-Proto and peer addresses never grant that exception.
                let insecure_origin = headers.get(http::header::ORIGIN).is_some_and(|origin| {
                    origin
                        .to_str()
                        .ok()
                        .and_then(|origin| url::Url::parse(origin).ok())
                        .is_none_or(|origin| origin.scheme() != "https")
                });
                if !self.config().allow_insecure
                    && (!self.config().secure_transport || insecure_origin)
                {
                    return Err(AuthError::InsecureTransport);
                }
                let username = username.ok_or(AuthError::Unauthorized)?;
                let password = password.ok_or(AuthError::Unauthorized)?;
                if !valid_username(&username)
                    || password.is_empty()
                    || password.len() > MAX_PASSWORD_BYTES
                    || password.contains('\0')
                {
                    return Err(AuthError::Unauthorized);
                }
                let permit = Arc::clone(&self.inner.pam_slots)
                    .try_acquire_owned()
                    .map_err(|_| AuthError::RateLimited)?;
                let verifier = Arc::clone(&self.inner.verifier);
                let service = self.config().pam_service.clone();
                let task = tokio::task::spawn_blocking(move || {
                    // The blocking task, not the cancellable request, owns the
                    // permit. A timed-out or disconnected request cannot make
                    // unbounded PAM tasks accumulate behind the semaphore.
                    let _permit = permit;
                    verifier(&service, username, password)
                });
                tokio::time::timeout(PAM_TIMEOUT, task)
                    .await
                    .map_err(|_| AuthError::Internal)?
                    .map_err(|_| AuthError::Internal)??
            }
        };
        if !valid_username(&identity.username) {
            return Err(AuthError::Unauthorized);
        }
        self.issue(identity)
    }

    /// Checks only issued tokens in PAM/proxy mode. Proxy headers alone cannot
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

    fn admit_login(&self, peer: Option<SocketAddr>) -> Result<(), AuthError> {
        let now = Instant::now();
        let mut attempts = self
            .inner
            .attempts
            .lock()
            .map_err(|_| AuthError::Internal)?;
        if now.duration_since(attempts.global.start) < RATE_WINDOW
            && attempts.global.count >= ATTEMPTS_GLOBAL
        {
            return Err(AuthError::RateLimited);
        }
        attempts
            .peers
            .retain(|_, bucket| now.duration_since(bucket.start) < RATE_WINDOW);
        let key = peer.map(|peer| peer.ip());
        if !attempts.peers.contains_key(&key) && attempts.peers.len() >= MAX_PEERS {
            // Never evict an active bucket to let attackers reset their limit.
            return Err(AuthError::RateLimited);
        }
        attempts
            .peers
            .entry(key)
            .or_insert_with(|| Bucket::new(now))
            .take(now, ATTEMPTS_PER_PEER)?;
        // Already-rejected peers cannot spend the shared PAM admission budget.
        attempts.global.take(now, ATTEMPTS_GLOBAL)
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
            return Err(AuthError::RateLimited);
        }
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

#[cfg(target_os = "linux")]
fn verify_pam(service: &str, username: &str, password: String) -> Result<Identity, AuthError> {
    use pam_client::{Context, Flag, conv_mock::Conversation};

    // Context construction, both checks, canonical-user retrieval and drop all
    // happen inside spawn_blocking. No PAM session or credential is retained.
    let conversation = Conversation::with_credentials(username.to_owned(), password);
    let mut context = Context::new(service, Some(username), conversation).map_err(|error| {
        tracing::warn!(pam_service = service, code = ?error.code(), "Cannot initialize PAM; verify the configured service policy and system modules");
        AuthError::Internal
    })?;
    context
        .authenticate(Flag::DISALLOW_NULL_AUTHTOK)
        .map_err(|error| pam_error(&error))?;
    context
        .acct_mgmt(Flag::NONE)
        .map_err(|error| pam_error(&error))?;
    let username = context.user().map_err(|error| {
        tracing::warn!(pam_service = service, code = ?error.code(), "PAM did not return a canonical account identity");
        AuthError::Internal
    })?;
    Ok(Identity { username })
}

#[cfg(target_os = "linux")]
fn pam_error(error: &pam_client::Error) -> AuthError {
    use pam_client::ErrorCode;

    match error.code() {
        ErrorCode::AUTH_ERR
        | ErrorCode::USER_UNKNOWN
        | ErrorCode::PERM_DENIED
        | ErrorCode::CRED_INSUFFICIENT
        | ErrorCode::MAXTRIES
        | ErrorCode::ACCT_EXPIRED
        | ErrorCode::NEW_AUTHTOK_REQD => AuthError::Unauthorized,
        _ => {
            tracing::warn!(code = ?error.code(), "PAM authentication is unavailable; check the policy, modules, and server permissions");
            AuthError::Internal
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn verify_pam(_service: &str, _username: &str, _password: String) -> Result<Identity, AuthError> {
    // An unsupported platform is never permission to bypass local auth.
    Err(AuthError::Internal)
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
    pub(crate) async fn signed_in(username: &str) -> Authorized {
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
            .login(None, None, &HeaderMap::from_iter(identity), None)
            .await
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
