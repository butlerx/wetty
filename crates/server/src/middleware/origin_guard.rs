//! Refusing Socket.IO requests from origins that may not open a terminal.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use http::StatusCode;
use http::header::{HOST, ORIGIN};

use crate::config::OriginPolicy;
use crate::config::server::OriginRefusal;
use crate::routes::problem::problem;
use crate::state::AppState;

const SEC_FETCH_SITE: &str = "sec-fetch-site";

/// The origin policy, and the path it guards.
#[derive(Debug, Clone)]
pub struct OriginGuard {
    policy: OriginPolicy,
    /// `{base}/socket.io`: polling and WebSocket requests both start with it.
    path: String,
}

impl OriginGuard {
    #[must_use]
    pub fn new(policy: OriginPolicy, path: String) -> Self {
        Self { policy, path }
    }

    fn guards(&self, path: &str) -> bool {
        path.strip_prefix(self.path.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }
}

/// Lets a Socket.IO request through only from an allowed origin.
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
        header(HOST.as_str()),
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
                "refused Socket.IO request"
            );
            problem(StatusCode::FORBIDDEN, "origin-not-allowed", detail)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::server::MissingOrigin;

    #[test]
    fn only_the_socket_io_path_is_guarded() {
        let policy =
            OriginPolicy::new(["http://localhost"], MissingOrigin::SameOriginOnly).expect("valid");
        let guard = OriginGuard::new(policy, "/wetty/socket.io".into());
        assert!(guard.guards("/wetty/socket.io"));
        assert!(guard.guards("/wetty/socket.io/"));
        assert!(!guard.guards("/wetty/socket.iox"));
        assert!(!guard.guards("/wetty"));
        assert!(!guard.guards("/socket.io/"));
    }
}
