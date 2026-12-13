//! The headers every page carries: helmet's defaults, as the TypeScript server set them.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::header::{self, HeaderName, HeaderValue};

use crate::config::Framing;
use crate::state::AppState;

/// The security header policy.
#[derive(Debug, Clone, Copy)]
pub struct SecurityHeaders {
    framing: Framing,
    /// `wss://` when serving HTTPS, `ws://` otherwise: for `connect-src`.
    websocket_scheme: &'static str,
}

const FIXED: [(HeaderName, HeaderValue); 10] = [
    (
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    ),
    (
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    ),
    (
        HeaderName::from_static("origin-agent-cluster"),
        HeaderValue::from_static("?1"),
    ),
    (
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer-when-downgrade"),
    ),
    (
        header::STRICT_TRANSPORT_SECURITY,
        HeaderValue::from_static("max-age=31536000; includeSubDomains"),
    ),
    (
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    ),
    (
        header::X_DNS_PREFETCH_CONTROL,
        HeaderValue::from_static("off"),
    ),
    (
        HeaderName::from_static("x-download-options"),
        HeaderValue::from_static("noopen"),
    ),
    (
        HeaderName::from_static("x-permitted-cross-domain-policies"),
        HeaderValue::from_static("none"),
    ),
    (header::X_XSS_PROTECTION, HeaderValue::from_static("0")),
];

impl SecurityHeaders {
    #[must_use]
    pub const fn new(framing: Framing, tls: bool) -> Self {
        Self {
            framing,
            websocket_scheme: if tls { "wss://" } else { "ws://" },
        }
    }

    /// The Content-Security-Policy for a page served to `host`.
    fn csp(self, host: &str) -> Option<HeaderValue> {
        let frame_ancestors = match self.framing {
            Framing::SameOrigin => "frame-ancestors 'self';",
            Framing::Any => "",
        };
        HeaderValue::try_from(format!(
            "default-src 'self';base-uri 'self';font-src 'self' data:;form-action 'self';{frame_ancestors}\
             img-src 'self' data:;object-src 'none';script-src 'self' 'unsafe-inline' 'unsafe-eval';\
             script-src-attr 'unsafe-inline';style-src 'self' 'unsafe-inline';upgrade-insecure-requests;\
             connect-src 'self' {}{host}",
            self.websocket_scheme
        ))
        .ok()
    }

    fn apply_to(self, host: &str, response: &mut Response) {
        let csp = self
            .csp(host)
            .map(|csp| (header::CONTENT_SECURITY_POLICY, csp));
        let frame = (self.framing == Framing::SameOrigin).then(|| {
            (
                header::X_FRAME_OPTIONS,
                HeaderValue::from_static("SAMEORIGIN"),
            )
        });
        response
            .headers_mut()
            .extend(FIXED.into_iter().chain(csp).chain(frame));
    }
}

/// Adds the security headers to the response.
pub async fn apply(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let mut response = next.run(request).await;
    state.security_headers().apply_to(&host, &mut response);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(policy: SecurityHeaders, host: &str) -> http::HeaderMap {
        let mut response = Response::default();
        policy.apply_to(host, &mut response);
        response.headers().clone()
    }

    #[test]
    fn connect_src_allows_the_page_hosts_websocket() {
        let plain = headers(
            SecurityHeaders::new(Framing::SameOrigin, false),
            "localhost:3000",
        );
        let csp = plain[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .expect("ascii");
        assert!(
            csp.ends_with("connect-src 'self' ws://localhost:3000"),
            "{csp}"
        );
        let tls = headers(
            SecurityHeaders::new(Framing::SameOrigin, true),
            "example.com",
        );
        assert!(
            tls[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains("wss://example.com")
        );
    }

    #[test]
    fn same_origin_framing_is_enforced_by_both_headers() {
        let headers = headers(SecurityHeaders::new(Framing::SameOrigin, false), "h");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "SAMEORIGIN");
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains("frame-ancestors 'self'")
        );
    }

    #[test]
    fn allowing_iframes_drops_both_framing_restrictions() {
        let headers = headers(SecurityHeaders::new(Framing::Any, false), "h");
        assert!(!headers.contains_key(header::X_FRAME_OPTIONS));
        assert!(
            !headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains("frame-ancestors")
        );
    }

    #[test]
    fn a_host_that_is_not_a_valid_header_value_still_gets_the_fixed_headers() {
        let headers = headers(
            SecurityHeaders::new(Framing::SameOrigin, false),
            "bad\nhost",
        );
        assert!(!headers.contains_key(header::CONTENT_SECURITY_POLICY));
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
