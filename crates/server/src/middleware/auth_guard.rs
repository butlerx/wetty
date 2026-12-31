//! Keep a visit lease valid throughout body extraction and HTTP execution.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::services::auth::AuthError;
use crate::state::AppState;

pub async fn check(
    State(state): State<Arc<AppState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let authorization = match state.auth().authorize(request.headers()) {
        Ok(authorization) => authorization,
        Err(error) => return error.into_response(),
    };
    // For the handlers, so each request is authorised once.
    request.extensions_mut().insert(authorization.clone());
    tokio::select! {
        biased;
        () = authorization.expired() => AuthError::Unauthorized.into_response(),
        response = next.run(request) => response,
    }
}
