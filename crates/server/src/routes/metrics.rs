//! `GET {base}/metrics`: Prometheus scrapes.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use http::header::CONTENT_TYPE;

use crate::config::BasePath;
use crate::state::AppState;

const CONTENT_TYPE_TEXT: &str = "text/plain; version=0.0.4; charset=utf-8";

pub fn routes(base: &BasePath) -> Router<Arc<AppState>> {
    Router::new().route(&base.join("/metrics"), get(get_metrics))
}

async fn get_metrics(
    State(state): State<Arc<AppState>>,
) -> ([(http::HeaderName, &'static str); 1], String) {
    (
        [(CONTENT_TYPE, CONTENT_TYPE_TEXT)],
        state.metrics().render(),
    )
}
