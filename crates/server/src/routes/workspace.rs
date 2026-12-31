//! Authenticated workspace API. Identity comes only from `Authorized`, never JSON.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection};
use axum::middleware::from_fn;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{BasePath, backend::BackendKind};
use crate::middleware::no_store;
use crate::services::auth::Authorized;
use crate::services::rex::{RexError, RexService, WorkspaceAction};
use crate::state::AppState;

use super::problem::problem;

pub fn routes(base: &BasePath) -> Router<Arc<AppState>> {
    Router::new()
        .route(&base.join("/backend"), get(backend))
        .route(&base.join("/workspace"), get(list).post(create))
        .route(&base.join("/workspace/undo"), post(undo_close))
        .route(
            &base.join("/workspace/{id}"),
            get(view).post(action).delete(destroy),
        )
        .layer(DefaultBodyLimit::max(8 * 1024))
        // Also covers auth/path/body extractor errors, not only handler responses.
        .layer(from_fn(no_store))
}

#[derive(Serialize)]
struct Backend {
    backend: BackendKind,
    username: String,
}

async fn backend(State(state): State<Arc<AppState>>, authorized: Authorized) -> Json<Backend> {
    Json(Backend {
        backend: state.sessions().backend(),
        username: authorized.identity().username.clone(),
    })
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Rex(#[from] RexError),
    #[error(
        "Session, tab, and pane management requires the Rex backend; this deployment uses PTY or SSH."
    )]
    Unavailable,
    #[error("Workspace request exceeds 8 KiB")]
    BodyTooLarge,
    #[error("Workspace requests require JSON")]
    NotJson,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code) = match self {
            Self::Rex(RexError::NotFound) => (StatusCode::NOT_FOUND, "workspace-not-found"),
            Self::Rex(RexError::Invalid) => (StatusCode::BAD_REQUEST, "invalid-workspace-request"),
            Self::Rex(RexError::Conflict) => (StatusCode::CONFLICT, "workspace-conflict"),
            Self::Rex(RexError::PaneOpen) => (StatusCode::CONFLICT, "workspace-pane-open"),
            Self::Rex(RexError::Storage) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace-storage-unavailable",
            ),
            Self::Rex(RexError::Connection) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace-connection-unavailable",
            ),
            Self::Unavailable => (StatusCode::NOT_IMPLEMENTED, "workspace-not-supported"),
            Self::BodyTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "workspace-body-too-large"),
            Self::NotJson => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "workspace-json-required",
            ),
        };
        problem(status, code, self.to_string())
    }
}

fn service(state: &AppState) -> Result<&RexService, Error> {
    state.sessions().rex().ok_or(Error::Unavailable)
}

fn body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, Error> {
    body.map(|Json(body)| body)
        .map_err(|rejection| match rejection.status() {
            StatusCode::PAYLOAD_TOO_LARGE => Error::BodyTooLarge,
            StatusCode::UNSUPPORTED_MEDIA_TYPE => Error::NotJson,
            _ => Error::Rex(RexError::Invalid),
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    label: Option<String>,
}

async fn list(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
) -> Result<Json<Value>, Error> {
    Ok(Json(
        service(&state)?
            .list(&authorized.identity().username)
            .await?,
    ))
}

async fn create(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    request: Result<Json<Create>, JsonRejection>,
) -> Result<Json<Value>, Error> {
    let request = body(request)?;
    Ok(Json(
        service(&state)?
            .create(&authorized.identity().username, request.label)
            .await?,
    ))
}

/// Brings back the pane, tab or session this account closed last.
async fn undo_close(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
) -> Result<Json<Value>, Error> {
    Ok(Json(
        service(&state)?
            .undo_close(&authorized.identity().username)
            .await?,
    ))
}

async fn view(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    Ok(Json(
        service(&state)?
            .view(&authorized.identity().username, &id)
            .await?,
    ))
}

async fn action(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    Path(id): Path<String>,
    request: Result<Json<WorkspaceAction>, JsonRejection>,
) -> Result<Json<Value>, Error> {
    let action = body(request)?;
    Ok(Json(
        service(&state)?
            .action(&authorized.identity().username, &id, action)
            .await?,
    ))
}

async fn destroy(
    State(state): State<Arc<AppState>>,
    authorized: Authorized,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    service(&state)?
        .destroy(&authorized.identity().username, &id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use http::Request;
    use http::header::CACHE_CONTROL;
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

    #[test]
    fn workspace_errors_implement_std_error_and_derive_safe_messages() {
        fn message(error: &impl std::error::Error) -> String {
            error.to_string()
        }
        let error: Error = RexError::NotFound.into();
        assert_eq!(message(&error), RexError::NotFound.to_string());
        assert!(message(&Error::Unavailable).contains("Rex backend"));
        assert!(message(&Error::BodyTooLarge).contains("8 KiB"));
        assert_eq!(error.into_response().status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn extractor_and_problem_errors_are_no_store() {
        let app = Router::new()
            .route("/denied", get(|| async { Error::Rex(RexError::NotFound) }))
            .route("/auth", get(|| async { StatusCode::UNAUTHORIZED }))
            .layer(from_fn(no_store));
        for path in ["/denied", "/auth"] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("response");
            assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
            if path == "/denied" {
                let body = response
                    .into_body()
                    .collect()
                    .await
                    .expect("body")
                    .to_bytes();
                let problem: Value = serde_json::from_slice(&body).expect("problem JSON");
                assert_eq!(problem["code"], "workspace-not-found");
                assert_eq!(
                    problem["detail"],
                    "This workspace is unavailable. Refresh the session list or select another session."
                );
            }
        }
    }

    #[tokio::test]
    async fn workspace_bodies_are_limited_and_rejections_use_problem_json() {
        async fn decode(request: Result<Json<Create>, JsonRejection>) -> Result<StatusCode, Error> {
            body(request)?;
            Ok(StatusCode::OK)
        }
        let app = Router::new()
            .route("/", axum::routing::post(decode))
            .layer(DefaultBodyLimit::max(8 * 1024))
            .layer(from_fn(no_store));
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/")
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"label":"x".repeat(9 * 1024)}).to_string(),
                    ))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let problem: Value = serde_json::from_slice(
            &response
                .into_body()
                .collect()
                .await
                .expect("body")
                .to_bytes(),
        )
        .expect("JSON");
        assert_eq!(problem["code"], "workspace-body-too-large");
    }

    #[test]
    fn create_rejects_browser_identity_and_claims() {
        assert!(
            serde_json::from_value::<Create>(json!({"label":"work","username":"victim"})).is_err()
        );
        assert!(serde_json::from_value::<Create>(json!({"session_id":"native-session"})).is_err());
        assert!(serde_json::from_value::<Create>(json!({})).is_ok());
    }

    #[test]
    fn error_responses_do_not_disclose_session_metadata() {
        assert_eq!(
            Error::Rex(RexError::NotFound).into_response().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            Error::Rex(RexError::Storage).into_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            Error::BodyTooLarge.into_response().status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }
}
