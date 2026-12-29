//! Request-scoped policies, as `from_fn` middleware.

pub mod auth_guard;
pub mod origin_guard;
pub mod security_headers;
pub mod trailing_slash;

use http::Request;
use tower_telemetry::{HealthcheckFilter, RequestFilter};

pub use origin_guard::OriginGuard;
pub use security_headers::SecurityHeaders;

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
