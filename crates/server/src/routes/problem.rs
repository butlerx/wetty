//! [`Problem`]: the server's error body.

use std::any::Any;
use std::borrow::Cow;

use axum::Json;
use axum::response::{IntoResponse, Response};
use http::StatusCode;
use serde::Serialize;

/// An error answer: `{ "status", "code", "detail" }`.
#[derive(Debug, Serialize)]
pub struct Problem {
    pub status: u16,
    pub code: &'static str,
    pub detail: Cow<'static, str>,
}

/// Builds the error response for `status`.
pub fn problem(
    status: StatusCode,
    code: &'static str,
    detail: impl Into<Cow<'static, str>>,
) -> Response {
    let body = Problem {
        status: status.as_u16(),
        code,
        detail: detail.into(),
    };
    (status, Json(body)).into_response()
}

/// `CatchPanicLayer`'s answer. The panic's text goes to the log, not the client.
#[expect(
    clippy::needless_pass_by_value,
    reason = "CatchPanicLayer hands over the payload by value"
)]
pub fn panicked(panic: Box<dyn Any + Send + 'static>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic");
    tracing::error!(panic = message, "request handler panicked");
    problem(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal-error",
        "The server failed to answer; try again",
    )
}
