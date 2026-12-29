//! Keep a visit lease valid throughout body extraction and HTTP execution.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::services::auth::AuthError;
use crate::state::AppState;

pub async fn check(State(state): State<Arc<AppState>>, request: Request, next: Next) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let authorization = match state.auth().authorize(request.headers(), peer) {
        Ok(authorization) => authorization,
        Err(error) => return error.into_response(),
    };
    tokio::select! {
        biased;
        () = authorization.expired() => AuthError::Unauthorized.into_response(),
        response = next.run(request) => response,
    }
}
