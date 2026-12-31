//! The headers every page carries: helmet's defaults, as the TypeScript server set them.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::header::{self, HeaderName, HeaderValue};

use crate::config::Framing;
use crate::state::AppState;

/// The security header policy.
#[derive(Debug, Clone)]
pub struct SecurityHeaders {
    /// The CSP `frame-ancestors` directive, with its `;`; empty when any
    /// site may frame the page.
    frame_ancestors: String,
    /// `X-Frame-Options: SAMEORIGIN`. It can't name other origins, so it's
    /// sent only when the page may be framed by its own origin alone.
    same_origin_only: bool,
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
    pub fn new(framing: &Framing, tls: bool) -> Self {
        let frame_ancestors = match framing {
            Framing::SameOrigin => "frame-ancestors 'self';".to_owned(),
            Framing::Origins(origins) => {
                origins.iter().fold(
                    "frame-ancestors 'self'".to_owned(),
                    |mut directive, origin| {
                        directive.push(' ');
                        directive.push_str(origin.as_str());
                        directive
                    },
                ) + ";"
            }
            Framing::Any => String::new(),
        };
        Self {
            frame_ancestors,
            same_origin_only: *framing == Framing::SameOrigin,
            websocket_scheme: if tls { "wss://" } else { "ws://" },
        }
    }

    /// The Content-Security-Policy for a page served to `host`.
    fn csp(&self, host: &str) -> Option<HeaderValue> {
        let frame_ancestors = &self.frame_ancestors;
        HeaderValue::try_from(format!(
            "default-src 'self';base-uri 'self';font-src 'self' data:;form-action 'self';{frame_ancestors}\
             img-src 'self' data:;object-src 'none';script-src 'self' 'unsafe-inline' 'unsafe-eval';\
             script-src-attr 'none';style-src 'self' 'unsafe-inline';upgrade-insecure-requests;\
             connect-src 'self' {}{host}",
            self.websocket_scheme
        ))
        .ok()
    }

    fn apply_to(&self, host: &str, response: &mut Response) {
        let csp = self
            .csp(host)
            .map(|csp| (header::CONTENT_SECURITY_POLICY, csp));
        let frame = self.same_origin_only.then(|| {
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
    use crate::models::Origin;

    fn headers(policy: &SecurityHeaders, host: &str) -> http::HeaderMap {
        let mut response = Response::default();
        policy.apply_to(host, &mut response);
        response.headers().clone()
    }

    #[test]
    fn connect_src_allows_the_page_hosts_websocket() {
        let plain = headers(
            &SecurityHeaders::new(&Framing::SameOrigin, false),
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
            &SecurityHeaders::new(&Framing::SameOrigin, true),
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
    fn scripts_in_attributes_never_run() {
        let headers = headers(&SecurityHeaders::new(&Framing::SameOrigin, false), "h");
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains("script-src-attr 'none';")
        );
    }

    #[test]
    fn same_origin_framing_is_enforced_by_both_headers() {
        let headers = headers(&SecurityHeaders::new(&Framing::SameOrigin, false), "h");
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
        let headers = headers(&SecurityHeaders::new(&Framing::Any, false), "h");
        assert!(!headers.contains_key(header::X_FRAME_OPTIONS));
        assert!(
            !headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains("frame-ancestors")
        );
    }

    #[test]
    fn listed_frame_ancestors_join_the_page_origin() {
        let origins = ["https://portal.example.com", "http://localhost:8080"]
            .map(|origin| Origin::parse(origin).expect("valid"));
        let headers = headers(
            &SecurityHeaders::new(&Framing::Origins(origins.to_vec()), false),
            "h",
        );
        // X-Frame-Options can't list origins, and would override nothing
        // useful: browsers that know frame-ancestors ignore it.
        assert!(!headers.contains_key(header::X_FRAME_OPTIONS));
        assert!(
            headers[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .expect("ascii")
                .contains(
                    "frame-ancestors 'self' https://portal.example.com http://localhost:8080;"
                )
        );
    }

    #[test]
    fn a_host_that_is_not_a_valid_header_value_still_gets_the_fixed_headers() {
        let headers = headers(
            &SecurityHeaders::new(&Framing::SameOrigin, false),
            "bad\nhost",
        );
        assert!(!headers.contains_key(header::CONTENT_SECURITY_POLICY));
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
}
