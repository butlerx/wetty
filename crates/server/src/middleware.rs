//! Request-scoped policies, as `from_fn` middleware.

pub mod auth_guard;
mod browser_host;
pub mod origin_guard;
pub mod security_headers;
pub mod trailing_slash;

use axum::extract::Request as HttpRequest;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use http::Request;
use http::header::CACHE_CONTROL;
use tower_telemetry::{HealthcheckFilter, RequestFilter};

pub use origin_guard::OriginGuard;
pub use security_headers::SecurityHeaders;

/// Keeps answers about a signed-in visitor out of every cache, errors included.
pub async fn no_store(request: HttpRequest, next: Next) -> Response {
    ([(CACHE_CONTROL, "no-store")], next.run(request).await).into_response()
}

/// No spans for Prometheus scrapes, terminal keystrokes or health checks:
/// they arrive every few seconds and say nothing about users.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProbeFilter;

impl RequestFilter for ProbeFilter {
    fn should_ignore<B>(request: &Request<B>) -> bool {
        let path = request.uri().path();
        path.ends_with("/metrics")
            || path.ends_with("/input")
            || path.ends_with("/control")
            || HealthcheckFilter::should_ignore(request)
    }
}
