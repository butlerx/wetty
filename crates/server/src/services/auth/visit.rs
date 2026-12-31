//! One signed-in browser visit, as the server's own code sees it.

use std::fmt;

use axum::extract::FromRequestParts;
use http::Extensions;
use http::request::Parts;
use serde::Serialize;
use tokio::sync::watch;
use tokio::time::Instant;

use super::error::AuthError;

/// An identity a trusted proxy vouched for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub username: String,
}

/// The identity and a cloneable lease shared by all transports in one visit.
#[derive(Clone)]
pub struct Authorized {
    pub(super) identity: Identity,
    pub(super) verified: bool,
    pub(super) lease: Lease,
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
pub(super) struct Lease {
    pub revoked: watch::Receiver<bool>,
    pub expires_at: Option<Instant>,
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

    /// What the auth guard found for this request. Refuses a route outside it.
    pub(crate) fn from_guard(extensions: &Extensions) -> Result<Self, AuthError> {
        extensions.get::<Self>().cloned().ok_or_else(|| {
            tracing::error!("a route that needs a signed-in visitor is outside the auth guard");
            AuthError::Internal
        })
    }
}

impl<S: Sync> FromRequestParts<S> for Authorized {
    type Rejection = AuthError;

    fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(Self::from_guard(&parts.extensions))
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
