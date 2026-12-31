//! Why a request was refused, as the browser sees it.

use axum::response::{IntoResponse, Response};
use http::StatusCode;
use http::header::{CACHE_CONTROL, WWW_AUTHENTICATE};

use crate::routes::problem::problem;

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
        let challenge = (self == Self::Unauthorized).then_some([(WWW_AUTHENTICATE, "Bearer")]);
        (
            [(CACHE_CONTROL, "no-store")],
            challenge,
            problem(self.status(), code, self.to_string()),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
