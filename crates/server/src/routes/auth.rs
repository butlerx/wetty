//! Public mode discovery and fresh-visit login, plus authenticated logout.
//! The parent router applies the same `OriginGuard` as terminal routes.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use http::header::CACHE_CONTROL;
use http::{HeaderMap, HeaderValue, StatusCode};
use serde::{Deserialize, Serialize};

use crate::config::BasePath;
use crate::config::auth::AuthMode;
use crate::services::auth::{AuthError, Authorized, LoginResult};
use crate::state::AppState;

/// No cookies are set. Clients keep tokens only in visit-scoped memory and use
/// a Bearer header (or the `wetty-auth.<token>` WebSocket subprotocol).
pub fn routes(base: &BasePath) -> Router<Arc<AppState>> {
    Router::new()
        .route(&base.join("/auth"), get(mode))
        .route(&base.join("/auth/login"), post(login))
        .route(&base.join("/auth/logout"), post(logout))
        .layer(DefaultBodyLimit::max(8 * 1024))
        // Covers extractor errors as well as successful responses.
        .layer(middleware::from_fn(no_store))
}

#[derive(Serialize)]
struct Mode {
    mode: AuthMode,
    required: bool,
}

async fn mode(State(state): State<Arc<AppState>>) -> Json<Mode> {
    let mode = state.auth().config().mode;
    Json(Mode {
        mode,
        required: mode != AuthMode::Disabled,
    })
}

// Deliberately no Debug: instrumentation must not print credentials.
#[derive(Deserialize)]
struct Login {
    username: Option<String>,
    password: Option<String>,
}

async fn login(
    State(state): State<Arc<AppState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(credentials): Json<Login>,
) -> Result<Json<LoginResult>, AuthError> {
    let peer = peer.map(|Extension(ConnectInfo(peer))| peer);
    state
        .auth()
        .login(credentials.username, credentials.password, &headers, peer)
        .await
        .map(Json)
}

async fn logout(
    State(state): State<Arc<AppState>>,
    _authorized: Authorized,
    headers: HeaderMap,
) -> Result<StatusCode, AuthError> {
    state.auth().revoke(&headers)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn no_store(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
