//! Refusing terminal requests from origins that may not open a terminal.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::header::ORIGIN;
use http::{HeaderMap, StatusCode};

use super::browser_host::browser_host;
use crate::config::server::OriginRefusal;
use crate::config::{BasePath, OriginPolicy};
use crate::routes::problem::problem;
use crate::routes::terminals;
use crate::state::AppState;

const SEC_FETCH_SITE: &str = "sec-fetch-site";
/// What `WeTTY`'s client adds to its requests: `CLIENT_HEADER` in
/// `src/protocol/messages.ts`.
const CLIENT_HEADER: &str = "x-wetty-client";
const X_FORWARDED_PROTO: &str = "x-forwarded-proto";

/// The origin policy, and the terminal paths it guards.
#[derive(Debug, Clone)]
pub struct OriginGuard {
    policy: OriginPolicy,
    /// Every path a terminal is opened or driven through, under the base.
    paths: Vec<String>,
    workspace: String,
    /// Whether `WeTTY` serves HTTPS itself.
    tls: bool,
}

impl OriginGuard {
    #[must_use]
    pub fn new(policy: OriginPolicy, base: &BasePath, tls: bool) -> Self {
        let paths = terminals::PATHS
            .iter()
            .copied()
            .chain(["/auth/login", "/auth/logout", "/backend", "/workspace"])
            .map(|path| base.join(path))
            .collect();
        Self {
            policy,
            paths,
            workspace: base.join("/workspace/"),
            tls,
        }
    }

    /// Whether `WeTTY`'s client sent the request, and not over HTTPS as far as
    /// the server can tell. Any client can set `X-Forwarded-Proto`, so it may
    /// only rule the request out.
    fn is_from_http_client(&self, headers: &HeaderMap) -> bool {
        let forwarded_https = headers
            .get_all(X_FORWARDED_PROTO)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|scheme| scheme.trim().eq_ignore_ascii_case("https"));
        headers.contains_key(CLIENT_HEADER) && !self.tls && !forwarded_https
    }

    fn guards(&self, path: &str) -> bool {
        let path = path.strip_suffix('/').unwrap_or(path);
        self.paths.iter().any(|guarded| guarded == path) || path.starts_with(&self.workspace)
    }
}

/// Lets a terminal request through only from an allowed origin.
pub async fn check(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let guard = state.origin_guard();
    if !guard.guards(request.uri().path()) {
        return next.run(request).await;
    }
    let headers = request.headers();
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    match guard.policy.check(
        header(ORIGIN.as_str()),
        header(SEC_FETCH_SITE),
        browser_host(state.auth().config(), request.uri(), headers),
        guard.is_from_http_client(headers),
    ) {
        Ok(()) => next.run(request).await,
        Err(refusal) => {
            let detail = match refusal {
                OriginRefusal::NotAllowed => {
                    "This origin may not open a terminal: add it with --allowed-origin"
                }
                OriginRefusal::Missing => {
                    "Requests without an Origin header are refused: set --allow-missing-origin for non-browser clients"
                }
            };
            tracing::info!(
                origin = header(ORIGIN.as_str()),
                ?refusal,
                "refused terminal request"
            );
            problem(StatusCode::FORBIDDEN, "origin-not-allowed", detail)
        }
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderName, HeaderValue};

    use super::*;
    use crate::config::server::MissingOrigin;

    #[test]
    fn the_clients_header_counts_only_where_https_is_not_known() {
        let from_http_client = |tls, sent: &[(&'static str, &'static str)]| {
            let policy = OriginPolicy::new(["http://localhost"], MissingOrigin::SameOriginOnly)
                .expect("valid");
            let headers: HeaderMap = sent
                .iter()
                .map(|&(name, value)| {
                    (
                        HeaderName::from_static(name),
                        HeaderValue::from_static(value),
                    )
                })
                .collect();
            OriginGuard::new(policy, &BasePath::parse("/"), tls).is_from_http_client(&headers)
        };
        let client = (CLIENT_HEADER, "1");
        assert!(from_http_client(false, &[client]));
        assert!(from_http_client(
            false,
            &[client, (X_FORWARDED_PROTO, "http")]
        ));
        assert!(!from_http_client(false, &[]));
        assert!(!from_http_client(true, &[client]));
        for forwarded in ["https", "HTTPS", "https, http", "http,https"] {
            assert!(
                !from_http_client(false, &[client, (X_FORWARDED_PROTO, forwarded)]),
                "{forwarded}"
            );
        }
    }

    #[test]
    fn terminal_authentication_and_workspace_paths_are_guarded() {
        let policy =
            OriginPolicy::new(["http://localhost"], MissingOrigin::SameOriginOnly).expect("valid");
        let guard = OriginGuard::new(policy, &BasePath::parse("/wetty"), false);
        for path in [
            "/wetty/ws",
            "/wetty/events",
            "/wetty/input",
            "/wetty/control/",
            "/wetty/auth/login",
            "/wetty/auth/logout",
            "/wetty/backend",
            "/wetty/workspace",
            "/wetty/workspace/session:123",
        ] {
            assert!(guard.guards(path), "{path}");
        }
        for path in [
            "/wetty",
            "/wetty/wsx",
            "/wetty/workspacex",
            "/ws",
            "/wetty/client/wetty.js",
        ] {
            assert!(!guard.guards(path), "{path}");
        }
    }
}
